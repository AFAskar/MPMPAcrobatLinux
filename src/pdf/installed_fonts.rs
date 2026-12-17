//! Exact installed TrueType faces for rich spans missing from the source PDF.
//! Fontconfig may return a substitute for any query, so inspect the actual face
//! identity before allowing its bytes into a requested-font resource.
use super::{appearance::RichFontMetrics, insert_bounded, sha256_bytes, EmbeddedFont};
use anyhow::Context;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

type EnvKey = Option<OsString>;

const MAX_FONT_CACHE_ENTRIES: usize = 256;

#[derive(Clone)]
struct CachedFallback {
    env_font: EnvKey,
    env_dir: EnvKey,
    path: PathBuf,
    dir_stamp: Option<SystemTime>,
    bytes_hash: [u8; 32],
}

#[derive(Clone)]
struct CachedFace {
    path: PathBuf,
    dir_stamp: Option<SystemTime>,
    bytes_hash: [u8; 32],
    metrics: RichFontMetrics,
    font_name: String,
}

type NameCacheMap = HashMap<(String, EnvKey), CachedFace>;
type FamilyCacheMap = HashMap<(String, u16, bool, EnvKey), CachedFace>;

static FALLBACK_CACHE: OnceLock<Mutex<Option<CachedFallback>>> = OnceLock::new();
static NAME_CACHE: OnceLock<Mutex<NameCacheMap>> = OnceLock::new();
static FAMILY_CACHE: OnceLock<Mutex<FamilyCacheMap>> = OnceLock::new();

fn dir_stamp(dir: &EnvKey) -> Option<SystemTime> {
    dir.as_ref()
        .and_then(|d| std::fs::metadata(d).ok())
        .and_then(|m| m.modified().ok())
}

fn read_verified_bytes(
    path: &Path,
    cached_dir_stamp: Option<SystemTime>,
    current_dir_stamp: Option<SystemTime>,
    bytes_hash: [u8; 32],
) -> Option<Vec<u8>> {
    if cached_dir_stamp != current_dir_stamp {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    (sha256_bytes(&bytes) == bytes_hash).then_some(bytes)
}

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
) -> Option<(PathBuf, EmbeddedFont)> {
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
                return Some((
                    path,
                    EmbeddedFont {
                        bytes,
                        metrics,
                        font_name,
                    },
                ));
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
    let current_dir_stamp = dir_stamp(&env_dir);
    let cache = FALLBACK_CACHE.get_or_init(|| Mutex::new(None));
    let cached = cache.lock().ok().and_then(|guard| guard.clone());
    if let Some(entry) = cached {
        if entry.env_font == env_font && entry.env_dir == env_dir {
            if let Some(bytes) = read_verified_bytes(
                &entry.path,
                entry.dir_stamp,
                current_dir_stamp,
                entry.bytes_hash,
            ) {
                return Ok(bytes);
            }
        }
    }
    let (path, bytes) = fallback_bytes_uncached()?;
    if ttf_parser::Face::parse(&bytes, 0).is_ok() {
        if let Ok(mut guard) = cache.lock() {
            *guard = Some(CachedFallback {
                env_font,
                env_dir,
                path,
                dir_stamp: current_dir_stamp,
                bytes_hash: sha256_bytes(&bytes),
            });
        }
    }
    Ok(bytes)
}

fn fallback_bytes_uncached() -> anyhow::Result<(PathBuf, Vec<u8>)> {
    if let Some(path) = std::env::var_os("MPMB_FONT") {
        let path = PathBuf::from(path);
        let bytes = std::fs::read(&path).context("read Unicode appearance font (MPMB_FONT)")?;
        return Ok((path, bytes));
    }
    for path in bundled_font_candidates("DejaVuSans.ttf") {
        if let Some(bytes) = default_font_at(&path) {
            return Ok((path, bytes));
        }
    }
    for path in [
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "C:\\Windows\\Fonts\\DejaVuSans.ttf",
    ] {
        let path = PathBuf::from(path);
        if let Some(bytes) = default_font_at(&path) {
            return Ok((path, bytes));
        }
    }
    #[cfg(not(target_os = "windows"))]
    if let Ok(output) = Command::new("fc-match")
        .args(["-f", "%{file}", "--", ":postscriptname=DejaVuSans"])
        .output()
    {
        if output.status.success() {
            if let Ok(path) = std::str::from_utf8(&output.stdout) {
                let path = PathBuf::from(path);
                if let Some(bytes) = default_font_at(&path) {
                    return Ok((path, bytes));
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
        let path = PathBuf::from(path);
        if let Ok(bytes) = std::fs::read(&path) {
            if ttf_parser::Face::parse(&bytes, 0).is_ok() {
                return Ok((path, bytes));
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
        fonts: &mut BTreeMap<String, EmbeddedFont>,
    ) {
        if fonts.contains_key(alias) {
            return;
        }
        // A saved document must remain usable without a system-font lookup.
        let embedded = fonts.values().find_map(|asset| {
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
        let env_dir = std::env::var_os("MPMB_FONT_DIR");
        let current_dir_stamp = dir_stamp(&env_dir);
        let cache_key = (family.to_owned(), weight, italic, env_dir);
        let cache = FAMILY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(entry) = lookup_verified_face(cache, &cache_key, current_dir_stamp) {
            fonts.insert(alias.to_owned(), entry);
            return;
        }
        let found = scan_dirs_for_face(&bundled_font_dirs(), |face| {
            matching_family(face, family, weight, italic)
        })
        .or_else(|| {
            let query = format!(
                "{family}:weight={}:slant={}",
                if weight == 700 { 200 } else { 80 },
                if italic { 100 } else { 0 }
            );
            fc_match_face(&query, |face| matching_family(face, family, weight, italic))
        });
        if let Some((path, asset)) = found {
            store_verified_face(cache, cache_key, path, current_dir_stamp, &asset);
            fonts.insert(alias.to_owned(), asset);
        }
    }

    pub fn resolve(&mut self, name: &str, fonts: &mut BTreeMap<String, EmbeddedFont>) {
        if fonts.contains_key(name) || !self.attempted.insert(name.to_owned()) {
            return;
        }
        let env_dir = std::env::var_os("MPMB_FONT_DIR");
        let current_dir_stamp = dir_stamp(&env_dir);
        let cache_key = (name.to_owned(), env_dir);
        let cache = NAME_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(entry) = lookup_verified_face(cache, &cache_key, current_dir_stamp) {
            fonts.insert(name.to_owned(), entry);
            return;
        }
        let found = scan_dirs_for_face(&bundled_font_dirs(), |face| matching_name(face, name))
            .or_else(|| {
                let canonical = name.replace(',', "-");
                fc_match_face(&format!(":postscriptname={canonical}"), |face| {
                    matching_name(face, name)
                })
            });
        if let Some((path, asset)) = found {
            store_verified_face(cache, cache_key, path, current_dir_stamp, &asset);
            fonts.insert(name.to_owned(), asset);
        }
    }
}

fn fc_match_face(
    query: &str,
    matcher: impl Fn(&ttf_parser::Face<'_>) -> Option<String>,
) -> Option<(PathBuf, EmbeddedFont)> {
    let output = Command::new("fc-match")
        .args(["-f", "%{file}", "--", query])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(std::str::from_utf8(&output.stdout).ok()?);
    let bytes = std::fs::read(&path).ok()?;
    let face = ttf_parser::Face::parse(&bytes, 0).ok()?;
    let font_name = matcher(&face)?;
    let metrics = RichFontMetrics::from_face(&face, None);
    Some((
        path,
        EmbeddedFont {
            bytes,
            metrics,
            font_name,
        },
    ))
}

fn lookup_verified_face<K: Eq + std::hash::Hash>(
    cache: &Mutex<HashMap<K, CachedFace>>,
    key: &K,
    current_dir_stamp: Option<SystemTime>,
) -> Option<EmbeddedFont> {
    let entry = cache.lock().ok().and_then(|g| g.get(key).cloned())?;
    if let Some(bytes) = read_verified_bytes(
        &entry.path,
        entry.dir_stamp,
        current_dir_stamp,
        entry.bytes_hash,
    ) {
        return Some(EmbeddedFont {
            bytes,
            metrics: entry.metrics,
            font_name: entry.font_name,
        });
    }
    if let Ok(mut guard) = cache.lock() {
        if guard
            .get(key)
            .is_some_and(|e| e.bytes_hash == entry.bytes_hash)
        {
            guard.remove(key);
        }
    }
    None
}

fn store_verified_face<K: Eq + std::hash::Hash>(
    cache: &Mutex<HashMap<K, CachedFace>>,
    key: K,
    path: PathBuf,
    dir_stamp: Option<SystemTime>,
    asset: &EmbeddedFont,
) {
    let entry = CachedFace {
        path,
        dir_stamp,
        bytes_hash: sha256_bytes(&asset.bytes),
        metrics: asset.metrics,
        font_name: asset.font_name.clone(),
    };
    if let Ok(mut guard) = cache.lock() {
        insert_bounded(&mut guard, key, entry, MAX_FONT_CACHE_ENTRIES);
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
        resolver.resolve_family("DejaVu Sans", "DejaVu Sans", 400, false, &mut fonts);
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
        let (_, found_bold) = scan_dirs_for_face(std::slice::from_ref(&dir), |face| {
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

    #[test]
    fn installed_font_cache_verifies_bytes_hash_and_invalidates_on_change() {
        let regular_path = test_font_path("DejaVuSans");
        let bold_path = test_font_path("DejaVuSans-Bold");
        let regular = std::fs::read(&regular_path).unwrap();
        let face = ttf_parser::Face::parse(&regular, 0).unwrap();
        let asset = EmbeddedFont {
            bytes: regular.clone(),
            metrics: RichFontMetrics::from_face(&face, None),
            font_name: "DejaVuSans".into(),
        };

        let dir = std::env::temp_dir().join(format!("mpmb-font-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let font_file = dir.join("DejaVuSans.ttf");
        std::fs::write(&font_file, &regular).unwrap();

        let stamp = dir_stamp(&Some(dir.as_os_str().to_os_string()));
        let cache = Mutex::new(HashMap::new());
        store_verified_face(&cache, "DejaVuSans", font_file.clone(), stamp, &asset);

        let hit = lookup_verified_face(&cache, &"DejaVuSans", stamp).expect("valid cache hit");
        assert_eq!(hit.bytes, regular);
        assert_eq!(hit.font_name, "DejaVuSans");

        // Changing directory mtime invalidates and evicts the cached entry.
        let different_stamp = stamp.map(|t| t + std::time::Duration::from_secs(1));
        assert!(lookup_verified_face(&cache, &"DejaVuSans", different_stamp).is_none());
        assert!(cache.lock().unwrap().is_empty());

        // Overwriting the font file with different bytes invalidates via SHA-256 check.
        store_verified_face(&cache, "DejaVuSans", font_file.clone(), stamp, &asset);
        let bold = std::fs::read(&bold_path).unwrap();
        std::fs::write(&font_file, &bold).unwrap();
        assert!(lookup_verified_face(&cache, &"DejaVuSans", stamp).is_none());
        assert!(cache.lock().unwrap().is_empty());

        // Deleting the font file also invalidates cleanly.
        store_verified_face(&cache, "DejaVuSans", font_file.clone(), stamp, &asset);
        std::fs::remove_file(&font_file).unwrap();
        assert!(lookup_verified_face(&cache, &"DejaVuSans", stamp).is_none());

        // Bounded eviction caps at MAX_FONT_CACHE_ENTRIES.
        let bounded = Mutex::new(HashMap::new());
        for i in 0..=MAX_FONT_CACHE_ENTRIES {
            store_verified_face(&bounded, i, font_file.clone(), None, &asset);
        }
        assert_eq!(bounded.lock().unwrap().len(), 1);
        assert!(bounded
            .lock()
            .unwrap()
            .contains_key(&MAX_FONT_CACHE_ENTRIES));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
