//! Exact installed TrueType faces for rich spans missing from the source PDF.
//! Fontconfig may return a substitute for any query, so inspect the actual face
//! identity before allowing its bytes into a requested-font resource.
use super::{appearance::RichFontMetrics, EmbeddedFont};
use anyhow::Context;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

type EnvKey = Option<std::ffi::OsString>;
type FallbackCacheEntry = (EnvKey, EnvKey, Vec<u8>);
type NameCacheMap = HashMap<(String, EnvKey), Option<EmbeddedFont>>;
type FamilyCacheMap = HashMap<(String, u16, bool, EnvKey), Option<EmbeddedFont>>;

const MAX_FONT_CACHE_ENTRIES: usize = 256;

static FALLBACK_CACHE: OnceLock<Mutex<Option<FallbackCacheEntry>>> = OnceLock::new();
static NAME_CACHE: OnceLock<Mutex<NameCacheMap>> = OnceLock::new();
static FAMILY_CACHE: OnceLock<Mutex<FamilyCacheMap>> = OnceLock::new();

fn bundled_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("MPMB_FONT_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.join("fonts"));
            dirs.push(dir.to_path_buf());
            dirs.push(
                dir.join("..")
                    .join("share")
                    .join("mpmb-reader")
                    .join("fonts"),
            );
        }
    }
    dirs.push(PathBuf::from("output/deps/fonts"));
    dirs.push(PathBuf::from("/app/share/mpmb-reader/fonts"));
    #[cfg(target_os = "windows")]
    dirs.push(PathBuf::from("C:\\Windows\\Fonts"));
    dirs
}

fn bundled_font_candidates(filename: &str) -> Vec<PathBuf> {
    bundled_font_dirs()
        .into_iter()
        .map(|d| d.join(filename))
        .collect()
}

fn scan_dirs_for_face(
    dirs: &[PathBuf],
    matcher: impl Fn(&ttf_parser::Face<'_>) -> Option<String>,
) -> Option<EmbeddedFont> {
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("ttf"))
            })
            .collect();
        files.sort();
        for path in files {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(face) = ttf_parser::Face::parse(&bytes, 0) else {
                continue;
            };
            if let Some(font_name) = matcher(&face) {
                let metrics = RichFontMetrics::from_face(&face, None);
                return Some(EmbeddedFont {
                    bytes,
                    metrics,
                    font_name,
                });
            }
        }
    }
    None
}

/// Preserve explicit overrides, but find the same default face across packaged
/// bundles and other OS/Linux distributions. Fontconfig's successful exit alone
/// does not identify a face.
pub(super) fn fallback_bytes() -> anyhow::Result<Vec<u8>> {
    let env_font = std::env::var_os("MPMB_FONT");
    let env_dir = std::env::var_os("MPMB_FONT_DIR");
    let cache = FALLBACK_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((ref f, ref d, ref bytes)) = *guard {
            if f == &env_font && d == &env_dir {
                return Ok(bytes.clone());
            }
        }
    }
    let bytes = fallback_bytes_uncached()?;
    ttf_parser::Face::parse(&bytes, 0).context("validate Unicode appearance font")?;
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((env_font, env_dir, bytes.clone()));
    }
    Ok(bytes)
}

fn fallback_bytes_uncached() -> anyhow::Result<Vec<u8>> {
    if let Some(path) = std::env::var_os("MPMB_FONT") {
        return std::fs::read(path).context("read Unicode appearance font (MPMB_FONT)");
    }
    for path in bundled_font_candidates("DejaVuSans.ttf") {
        if let Some(bytes) = default_font_at(&path) {
            return Ok(bytes);
        }
    }
    for path in [
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "C:\\Windows\\Fonts\\DejaVuSans.ttf",
    ] {
        if let Some(bytes) = default_font_at(Path::new(path)) {
            return Ok(bytes);
        }
    }
    #[cfg(not(target_os = "windows"))]
    if let Ok(output) = Command::new("fc-match")
        .args(["-f", "%{file}", "--", ":postscriptname=DejaVuSans"])
        .output()
    {
        if output.status.success() {
            if let Ok(path) = std::str::from_utf8(&output.stdout) {
                if let Some(bytes) = default_font_at(Path::new(path)) {
                    return Ok(bytes);
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    for path in [
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "C:\\Windows\\Fonts\\calibri.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            if ttf_parser::Face::parse(&bytes, 0).is_ok() {
                return Ok(bytes);
            }
        }
    }
    anyhow::bail!("DejaVu Sans TrueType font unavailable; install it or set MPMB_FONT")
}

fn default_font_at(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    let face = ttf_parser::Face::parse(&bytes, 0).ok()?;
    matching_name(&face, "DejaVuSans")?;
    Some(bytes)
}

#[derive(Default)]
pub(super) struct Resolver {
    attempted: BTreeSet<String>,
    attempted_families: BTreeSet<(String, u16, bool)>,
}
impl Resolver {
    pub fn resolve_family(
        &mut self,
        alias: &str,
        family: &str,
        weight: u16,
        italic: bool,
        base_fonts: Option<&BTreeMap<String, EmbeddedFont>>,
        fonts: &mut BTreeMap<String, EmbeddedFont>,
    ) {
        if base_fonts.is_some_and(|base| base.contains_key(alias)) || fonts.contains_key(alias) {
            return;
        }
        // A saved document must remain usable without a system-font lookup.
        let embedded = base_fonts
            .into_iter()
            .flat_map(|base| base.values())
            .chain(fonts.values())
            .find_map(|asset| {
                let face = ttf_parser::Face::parse(&asset.bytes, 0).ok()?;
                let font_name = matching_family(&face, family, weight, italic)?;
                Some(EmbeddedFont {
                    bytes: asset.bytes.clone(),
                    metrics: asset.metrics,
                    font_name,
                })
            });
        if let Some(asset) = embedded {
            fonts.insert(alias.to_owned(), asset);
            return;
        }
        if !self
            .attempted_families
            .insert((family.to_owned(), weight, italic))
        {
            return;
        }
        let cache_key = (
            family.to_owned(),
            weight,
            italic,
            std::env::var_os("MPMB_FONT_DIR"),
        );
        let cache = FAMILY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock() {
            if let Some(cached) = guard.get(&cache_key) {
                if let Some(asset) = cached {
                    fonts.insert(alias.to_owned(), asset.clone());
                }
                return;
            }
        }
        let found = if let Some(asset) = scan_dirs_for_face(&bundled_font_dirs(), |face| {
            matching_family(face, family, weight, italic)
        }) {
            Some(asset)
        } else {
            let query = format!(
                "{family}:weight={}:slant={}",
                if weight == 700 { 200 } else { 80 },
                if italic { 100 } else { 0 }
            );
            Command::new("fc-match")
                .args(["-f", "%{file}", "--", &query])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| {
                    let face = ttf_parser::Face::parse(&bytes, 0).ok()?;
                    let font_name = matching_family(&face, family, weight, italic)?;
                    let metrics = RichFontMetrics::from_face(&face, None);
                    Some(EmbeddedFont {
                        bytes,
                        metrics,
                        font_name,
                    })
                })
        };
        if let Some(asset) = found {
            if let Ok(mut guard) = cache.lock() {
                if guard.len() >= MAX_FONT_CACHE_ENTRIES {
                    guard.clear();
                }
                guard.insert(cache_key, Some(asset.clone()));
            }
            fonts.insert(alias.to_owned(), asset);
        }
    }

    pub fn resolve(&mut self, name: &str, fonts: &mut BTreeMap<String, EmbeddedFont>) {
        if fonts.contains_key(name) || !self.attempted.insert(name.to_owned()) {
            return;
        }
        let cache_key = (name.to_owned(), std::env::var_os("MPMB_FONT_DIR"));
        let cache = NAME_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock() {
            if let Some(cached) = guard.get(&cache_key) {
                if let Some(asset) = cached {
                    fonts.insert(name.to_owned(), asset.clone());
                }
                return;
            }
        }
        let found = if let Some(asset) =
            scan_dirs_for_face(&bundled_font_dirs(), |face| matching_name(face, name))
        {
            Some(asset)
        } else {
            let canonical = name.replace(',', "-");
            Command::new("fc-match")
                .args([
                    "-f",
                    "%{file}",
                    "--",
                    &format!(":postscriptname={canonical}"),
                ])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| {
                    let face = ttf_parser::Face::parse(&bytes, 0).ok()?;
                    let font_name = matching_name(&face, name)?;
                    let metrics = RichFontMetrics::from_face(&face, None);
                    Some(EmbeddedFont {
                        bytes,
                        metrics,
                        font_name,
                    })
                })
        };
        if let Some(asset) = found {
            if let Ok(mut guard) = cache.lock() {
                if guard.len() >= MAX_FONT_CACHE_ENTRIES {
                    guard.clear();
                }
                guard.insert(cache_key, Some(asset.clone()));
            }
            fonts.insert(name.to_owned(), asset);
        }
    }
}

fn matching_family(
    face: &ttf_parser::Face<'_>,
    family: &str,
    weight: u16,
    italic: bool,
) -> Option<String> {
    face.tables().glyf?;
    let named = |id, expected: &str| {
        face.names().into_iter().any(|entry| {
            entry.name_id == id
                && entry
                    .to_string()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(expected.trim()))
        })
    };
    let preferred = named(ttf_parser::name_id::TYPOGRAPHIC_FAMILY, family)
        && face.weight().to_number() == weight
        && face.width().to_number() == 5
        && face.is_italic() == italic;
    // Legacy families can include a weight/width in the family itself, such
    // as Arial Narrow or Calibri Light. Match their actual subfamily as well.
    let subfamilies: &[&str] = match (weight, italic) {
        (400, false) => &["Regular", "Normal", "Roman", "Book"],
        (400, true) => &["Italic", "Oblique"],
        (700, false) => &["Bold"],
        (700, true) => &["Bold Italic", "Bold Oblique", "BoldItalic", "BoldOblique"],
        _ => return None,
    };
    let legacy = named(ttf_parser::name_id::FAMILY, family)
        && subfamilies
            .iter()
            .any(|style| named(ttf_parser::name_id::SUBFAMILY, style));
    if !preferred && !legacy {
        return None;
    }
    face.names()
        .into_iter()
        .filter(|entry| entry.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
        .find_map(|entry| entry.to_string().filter(|name| !name.is_empty()))
}

fn matching_name(face: &ttf_parser::Face<'_>, requested: &str) -> Option<String> {
    // The existing writer embeds CIDFontType2. CFF and nonzero collection
    // members need separate support rather than invalid TrueType resources.
    face.tables().glyf?;
    face.names()
        .into_iter()
        .filter(|entry| entry.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
        .filter_map(|entry| entry.to_string())
        .find(|actual| actual == requested || *actual == requested.replace(',', "-"))
}

/// Tests require these exact faces, but their package directories vary by distro/OS.
#[cfg(test)]
pub(super) fn test_font_path(face: &str) -> PathBuf {
    let filename = match face {
        "DejaVuSans" => "DejaVuSans.ttf",
        "DejaVuSans-Bold" => "DejaVuSans-Bold.ttf",
        _ => panic!("Unknown required test face {face}"),
    };
    let mut paths = bundled_font_candidates(filename);
    paths.extend([
        PathBuf::from(format!("/usr/share/fonts/dejavu-sans-fonts/{filename}")),
        PathBuf::from(format!("/usr/share/fonts/truetype/dejavu/{filename}")),
        PathBuf::from(format!("/usr/share/fonts/TTF/{filename}")),
        PathBuf::from(format!("C:\\Windows\\Fonts\\{filename}")),
    ]);
    paths
        .into_iter()
        .find(|path| {
            std::fs::read(path).ok().is_some_and(|bytes| {
                ttf_parser::Face::parse(&bytes, 0)
                    .ok()
                    .is_some_and(|font| matching_name(&font, face).as_deref() == Some(face))
            })
        })
        .unwrap_or_else(|| {
            panic!(
                "Install the exact {face} TrueType face (or set MPMB_FONT_DIR) to run font tests"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn family_lookup_checks_face_style_and_reuses_embedded_bytes_first() {
        let bytes =
            std::fs::read(crate::pdf::installed_fonts::test_font_path("DejaVuSans")).unwrap();
        let face = ttf_parser::Face::parse(&bytes, 0).unwrap();
        assert_eq!(
            matching_family(&face, "DejaVu Sans", 400, false).as_deref(),
            Some("DejaVuSans")
        );
        assert!(matching_family(&face, "Missing Family", 400, false).is_none());
        assert!(matching_family(&face, "DejaVu Sans", 700, false).is_none());
        assert!(matching_family(&face, "DejaVu Sans", 400, true).is_none());
        let metrics = RichFontMetrics::from_face(&face, None);
        let mut fonts = BTreeMap::from([(
            "OriginalResource".into(),
            EmbeddedFont {
                bytes: bytes.clone(),
                metrics,
                font_name: "DejaVuSans".into(),
            },
        )]);
        let mut resolver = Resolver::default();
        // A previous failed system lookup must not suppress a new embedded face.
        resolver
            .attempted_families
            .insert(("DejaVu Sans".into(), 400, false));
        resolver.resolve_family("DejaVu Sans", "DejaVu Sans", 400, false, None, &mut fonts);
        assert_eq!(fonts["DejaVu Sans"].font_name, "DejaVuSans");
        assert_eq!(fonts["DejaVu Sans"].bytes, bytes);
    }
    #[test]
    fn installed_substitutes_cannot_masquerade_as_requested_faces() {
        let bytes =
            std::fs::read(crate::pdf::installed_fonts::test_font_path("DejaVuSans")).unwrap();
        assert_eq!(
            default_font_at(&crate::pdf::installed_fonts::test_font_path("DejaVuSans")),
            Some(bytes.clone())
        );
        assert!(
            default_font_at(&crate::pdf::installed_fonts::test_font_path(
                "DejaVuSans-Bold"
            ))
            .is_none()
        );
        let face = ttf_parser::Face::parse(&bytes, 0).unwrap();
        assert_eq!(
            matching_name(&face, "DejaVuSans").as_deref(),
            Some("DejaVuSans")
        );
        assert!(matching_name(&face, "SegoeUI-Italic").is_none());
        assert!(matching_name(&face, "DejaVuSans-Bold").is_none());
        let bold = std::fs::read(crate::pdf::installed_fonts::test_font_path(
            "DejaVuSans-Bold",
        ))
        .unwrap();
        let bold = ttf_parser::Face::parse(&bold, 0).unwrap();
        assert_eq!(
            matching_name(&bold, "DejaVuSans,Bold").as_deref(),
            Some("DejaVuSans-Bold")
        );

        // Bundled/directory scan resolves exact bold face without calling fc-match.
        let dir = std::env::temp_dir().join(format!("mpmb-font-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(
            crate::pdf::installed_fonts::test_font_path("DejaVuSans"),
            dir.join("DejaVuSans.ttf"),
        )
        .unwrap();
        std::fs::copy(
            crate::pdf::installed_fonts::test_font_path("DejaVuSans-Bold"),
            dir.join("DejaVuSans-Bold.ttf"),
        )
        .unwrap();
        let found_bold = scan_dirs_for_face(std::slice::from_ref(&dir), |face| {
            matching_family(face, "DejaVu Sans", 700, false)
        })
        .expect("should resolve DejaVu Sans Bold from directory without fc-match");
        assert_eq!(found_bold.font_name, "DejaVuSans-Bold");
        assert!(scan_dirs_for_face(std::slice::from_ref(&dir), |face| {
            matching_family(face, "DejaVu Sans", 700, true)
        })
        .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
