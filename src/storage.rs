use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
static CONFLICT_SEQ: AtomicU64 = AtomicU64::new(1);

#[cfg(all(test, unix))]
static FAIL_SIDECAR_REMOVE_PATHS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<PathBuf, usize>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
#[cfg(test)]
static FAIL_POST_PUBLISH_READ_PATHS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<PathBuf, usize>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
#[cfg(test)]
static FAIL_FILE_IDENTITY_PATHS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<PathBuf, usize>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
pub(crate) struct ScopedPathFaultGuard {
    map: &'static Mutex<std::collections::HashMap<PathBuf, usize>>,
    path: PathBuf,
}

#[cfg(test)]
impl Drop for ScopedPathFaultGuard {
    fn drop(&mut self) {
        let mut guard = self.map.lock().unwrap();
        if let Some(count) = guard.get_mut(&self.path) {
            if *count <= 1 {
                guard.remove(&self.path);
            } else {
                *count -= 1;
            }
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) fn fail_sidecar_remove_for_path(path: PathBuf) -> ScopedPathFaultGuard {
    *FAIL_SIDECAR_REMOVE_PATHS
        .lock()
        .unwrap()
        .entry(path.clone())
        .or_insert(0) += 1;
    ScopedPathFaultGuard {
        map: &FAIL_SIDECAR_REMOVE_PATHS,
        path,
    }
}

#[cfg(test)]
pub(crate) fn fail_post_publish_read_for_path(path: PathBuf) -> ScopedPathFaultGuard {
    *FAIL_POST_PUBLISH_READ_PATHS
        .lock()
        .unwrap()
        .entry(path.clone())
        .or_insert(0) += 1;
    ScopedPathFaultGuard {
        map: &FAIL_POST_PUBLISH_READ_PATHS,
        path,
    }
}

#[cfg(test)]
fn fail_file_identity_for_path(path: PathBuf) -> ScopedPathFaultGuard {
    *FAIL_FILE_IDENTITY_PATHS
        .lock()
        .unwrap()
        .entry(path.clone())
        .or_insert(0) += 1;
    ScopedPathFaultGuard {
        map: &FAIL_FILE_IDENTITY_PATHS,
        path,
    }
}

pub const MAX_PDF_BYTES: usize = 64 * 1024 * 1024;
const MAX_SIDECAR_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_GIT_TIMEOUT_SECS: u64 = 60;
const STAGING_PREFIX: &str = ".mpmb-tmp-";
const STAGING_SUFFIX: &str = ".tmp";
const GIT_ENV_SCRUB_KEYS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

#[derive(Debug)]
pub struct TemplateNotFoundError {
    pub path: String,
}

impl std::fmt::Display for TemplateNotFoundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "template not found: {}", self.path)
    }
}

impl std::error::Error for TemplateNotFoundError {}

#[derive(Debug)]
pub struct SheetAlreadyExistsError {
    pub path: String,
    pub allow_overwrite_hint: bool,
}

impl std::fmt::Display for SheetAlreadyExistsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.allow_overwrite_hint {
            write!(
                f,
                "sheet already exists: {} (pass overwrite=true to replace)",
                self.path
            )
        } else {
            write!(f, "sheet already exists: {}", self.path)
        }
    }
}

impl std::error::Error for SheetAlreadyExistsError {}

#[derive(Debug)]
pub struct SidecarConflictError {
    pub message: String,
}

impl std::fmt::Display for SidecarConflictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SidecarConflictError {}

#[derive(Clone, Debug)]
pub struct GitConfig {
    pub repo_url: String,
    pub branch: String,
    pub remote: String,
    pub ssh_key: Option<PathBuf>,
    pub ssh_known_hosts: Option<PathBuf>,
    pub https_token: Option<String>,
    pub author_name: String,
    pub author_email: String,
    pub conflict_prefix: String,
    pub timeout_secs: u64,
}

impl GitConfig {
    pub fn new(repo_url: impl Into<String>) -> Self {
        Self {
            repo_url: repo_url.into(),
            branch: "main".into(),
            remote: "origin".into(),
            ssh_key: None,
            ssh_known_hosts: None,
            https_token: None,
            author_name: "MPMB Reader".into(),
            author_email: "mpmb-reader@local".into(),
            conflict_prefix: "conflict".into(),
            timeout_secs: DEFAULT_GIT_TIMEOUT_SECS,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StoreConfig {
    pub root: PathBuf,
    pub git: Option<GitConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SheetEntry {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub modified_unix: u64,
    #[serde(default)]
    pub is_template: bool,
    pub has_state_sidecar: bool,
    pub character_name: Option<String>,
    pub class_and_levels: Option<String>,
    pub level: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SaveResult {
    Saved {
        sha256: String,
        size_bytes: u64,
        sidecar_written: bool,
    },
    PartialSidecarFailed {
        sha256: String,
        size_bytes: u64,
        sidecar_error: String,
    },
    Conflict {
        expected_sha256: String,
        current_sha256: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitStatus {
    pub enabled: bool,
    pub repo_url: Option<String>,
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub head_subject: Option<String>,
    pub dirty: bool,
    pub changed_files: Vec<String>,
    pub ahead: usize,
    pub behind: usize,
    #[serde(default)]
    pub head_backed_up: bool,
    pub last_conflict_branch: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct ConflictBackupMarker {
    sha: String,
    branch: String,
    destination_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullResult {
    pub updated: bool,
    pub dirty: bool,
    pub old_head: Option<String>,
    pub new_head: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncResult {
    pub status: String,
    pub committed: bool,
    pub pushed: bool,
    pub commit_sha: Option<String>,
    pub branch: String,
    pub conflict_branch: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub date: String,
    pub author: String,
    pub subject: String,
}

#[derive(Default)]
struct GitRuntimeMeta {
    last_conflict_branch: Option<String>,
    last_error: Option<String>,
}

pub struct SheetStore {
    root: PathBuf,
    git: Option<GitConfig>,
    lock: Mutex<GitRuntimeMeta>,
}

impl SheetStore {
    pub fn open(config: StoreConfig) -> Result<Self> {
        fs::create_dir_all(&config.root)
            .with_context(|| format!("failed to create sheet store {}", config.root.display()))?;
        let root = config.root.canonicalize().unwrap_or(config.root);
        let store = Self {
            root,
            git: config.git,
            lock: Mutex::new(GitRuntimeMeta::default()),
        };
        if store.git.is_some() {
            store.bootstrap_git()?;
        }
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn git_enabled(&self) -> bool {
        self.git.is_some()
    }

    pub fn git_branch(&self) -> Option<&str> {
        self.git.as_ref().map(|g| g.branch.as_str())
    }

    pub fn resolve_safe_pdf_path(&self, rel: &str) -> Result<(String, PathBuf)> {
        let raw = rel.replace('\\', "/");
        let parts = validate_safe_rel_pdf_path(&raw)?;
        let normalized = parts.join("/");
        let abs = self.ensure_within_store(&parts)?;
        Ok((normalized, abs))
    }

    /// Returns whether `rel` resolves inside the store's `templates/` directory,
    /// accounting for case, Unicode, and Windows 8.3 short-name directory aliases
    /// by comparing top-level directory filesystem identities (failing closed on error).
    pub fn is_template_resolved_path(&self, rel: &str) -> Result<bool> {
        let (normalized, _) = self.resolve_safe_pdf_path(rel)?;
        is_path_in_templates_dir(&self.root, &normalized)
    }

    fn ensure_within_store(&self, parts: &[String]) -> Result<PathBuf> {
        let mut cur = self.root.clone();
        for seg in parts {
            cur.push(seg);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        bail!(
                            "symlinks are not permitted inside the sheet store: {}",
                            cur.display()
                        );
                    }
                    let canon = cur.canonicalize().with_context(|| {
                        format!("failed to canonicalize store path {}", cur.display())
                    })?;
                    if !canon.starts_with(&self.root) {
                        bail!("resolved sheet path escapes store root");
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(cur)
    }

    pub fn sidecar_path_for(pdf_path: &Path) -> PathBuf {
        let fname = pdf_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("sheet.pdf");
        pdf_path.with_file_name(format!("{fname}.state.json"))
    }

    fn legacy_sidecar_path_for(pdf_path: &Path) -> PathBuf {
        let stem = pdf_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sheet");
        pdf_path.with_file_name(format!("{stem}.state.json"))
    }

    fn check_create_sidecar_conflicts(pdf_path: &Path) -> Result<()> {
        let primary = Self::sidecar_path_for(pdf_path);
        let legacy = Self::legacy_sidecar_path_for(pdf_path);
        for (sc, is_primary) in [(primary, true), (legacy, false)] {
            let meta = match fs::symlink_metadata(&sc) {
                Ok(m) => m,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(anyhow::Error::new(err).context(format!(
                        "failed to inspect sidecar destination {}",
                        sc.display()
                    )));
                }
            };
            if !meta.is_file() || meta.file_type().is_symlink() {
                if is_primary {
                    bail!(
                        "sidecar destination is not a regular file: {}",
                        sc.display()
                    );
                }
                continue;
            }
            if !sidecar_claimed_by_other_pdf(pdf_path, &sc)? {
                continue;
            }
            let owner_matches = sidecar_explicit_owner_matches(&sc, pdf_path);
            if owner_matches == Some(true) {
                continue;
            }
            // Reject whenever creating `pdf_path` would either:
            // - claim another existing sheet's legacy sidecar as `pdf_path`'s primary sidecar
            //   (which would also collide on future saves), or
            // - turn a pre-existing unstamped sidecar owned by another sheet ambiguous and
            //   hide that sheet's metadata.
            if is_primary || owner_matches.is_none() {
                return Err(anyhow::Error::new(SidecarConflictError {
                    message: format!(
                        "conflict: destination sidecar {} belongs to another existing sheet; choose a different character name",
                        sc.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("sidecar")
                    ),
                }));
            }
        }
        Ok(())
    }

    fn ensure_primary_sidecar_writable_for(pdf_path: &Path, sidecar_path: &Path) -> Result<()> {
        let Ok(meta) = fs::symlink_metadata(sidecar_path) else {
            return Ok(());
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            bail!(
                "sidecar destination is not a regular file: {}",
                sidecar_path.display()
            );
        }
        if sidecar_claimed_by_other_pdf(pdf_path, sidecar_path)?
            && sidecar_explicit_owner_matches(sidecar_path, pdf_path) != Some(true)
        {
            return Err(anyhow::Error::new(SidecarConflictError {
                message: format!(
                    "conflict: sidecar destination {} is shared with another existing sheet and will not be overwritten",
                    sidecar_path.display()
                ),
            }));
        }
        Ok(())
    }

    fn invalidate_sidecars_for(pdf_path: &Path) -> Result<()> {
        for sc in [
            Self::sidecar_path_for(pdf_path),
            Self::legacy_sidecar_path_for(pdf_path),
        ] {
            let Ok(meta) = fs::symlink_metadata(&sc) else {
                continue;
            };
            if !meta.is_file() || meta.file_type().is_symlink() {
                continue;
            }
            // Never remove a sidecar that another existing PDF in the same directory
            // derives as its primary or legacy sidecar (e.g. `Hero.pdf` vs `Hero.pdf.pdf`,
            // or case-variant siblings like `Hero.PDF` vs `Hero.pdf`), unless the sidecar
            // explicitly declares `pdf_path` as its sole owner via `pdfFileName`.
            // Fail closed if directory ownership cannot be verified.
            if sidecar_claimed_by_other_pdf(pdf_path, &sc)?
                && sidecar_explicit_owner_matches(&sc, pdf_path) != Some(true)
            {
                continue;
            }
            #[cfg(all(test, unix))]
            let remove_res = {
                let injected = FAIL_SIDECAR_REMOVE_PATHS.lock().unwrap().contains_key(&sc);
                if injected {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "injected orphan sidecar removal failure",
                    ))
                } else {
                    fs::remove_file(&sc)
                }
            };
            #[cfg(not(all(test, unix)))]
            let remove_res = fs::remove_file(&sc);
            match remove_res {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(anyhow::Error::new(err).context(format!(
                        "failed to remove stale sidecar {}; delete or unlock it before retrying",
                        sc.display()
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn list_sheets(&self) -> Result<Vec<SheetEntry>> {
        let _guard = self.lock.lock().unwrap();
        let template_scan = collect_template_dir_ids_best_effort(&self.root)?;
        let mut out = Vec::new();
        collect_pdfs(&self.root, &self.root, &template_scan, None, &mut out)?;
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    pub fn read_sheet_bytes(&self, rel: &str) -> Result<(String, PathBuf, Vec<u8>, String)> {
        let _guard = self.lock.lock().unwrap();
        let (normalized, abs) = self.resolve_safe_pdf_path(rel)?;
        let meta = match fs::symlink_metadata(&abs) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(anyhow::Error::new(e).context(format!("sheet not found: {normalized}")));
            }
            Err(e) => {
                return Err(
                    anyhow::Error::new(e).context(format!("failed to stat sheet: {normalized}"))
                );
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            bail!("sheet path must be a regular file: {normalized}");
        }
        if meta.len() as usize > MAX_PDF_BYTES {
            bail!("sheet exceeds 64 MiB limit");
        }
        let bytes = read_bounded(&abs, MAX_PDF_BYTES)
            .with_context(|| format!("failed reading {normalized}"))?;
        let sha = sha256_hex(&bytes);
        Ok((normalized, abs, bytes, sha))
    }

    pub fn start_staged_upload(&self, rel: &str) -> Result<(String, StagedUpload)> {
        let _guard = self.lock.lock().unwrap();
        let (normalized, abs) = self.resolve_safe_pdf_path(rel)?;
        reject_reserved_sidecar_parent_path(&normalized)?;
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)?;
        }
        let staged = StagedUpload::create(&abs)?;
        Ok((normalized, staged))
    }

    pub fn commit_staged_upload(
        &self,
        rel: &str,
        staged: StagedUpload,
        overwrite: bool,
    ) -> Result<SheetEntry> {
        self.commit_staged_upload_inner(rel, staged, overwrite, true)
    }

    fn commit_staged_upload_inner(
        &self,
        rel: &str,
        mut staged: StagedUpload,
        overwrite: bool,
        allow_overwrite_hint: bool,
    ) -> Result<SheetEntry> {
        staged.finish()?;
        // Fully parse the staged PDF before acquiring the store lock or touching
        // any existing PDF/sidecar so truncated or corrupted uploads can never
        // overwrite a valid character sheet.
        staged.validate_pdf()?;
        let (staged_size, staged_sha) = staged.staged_size_and_sha256();
        let _guard = self.lock.lock().unwrap();
        let (normalized, abs) = self.resolve_safe_pdf_path(rel)?;
        reject_reserved_sidecar_parent_path(&normalized)?;
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)?;
        }
        // Hold the cross-process store lock until after publication and entry assembly
        // so the returned entry describes the exact bytes published by this operation.
        let _commit_lock = acquire_store_lock(&self.root)?;
        if overwrite {
            let dest_absent = match fs::symlink_metadata(&abs) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                    bail!("cannot overwrite non-regular file at {normalized}");
                }
                Ok(_) => false,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
                Err(err) => {
                    return Err(anyhow::Error::new(err)
                        .context(format!("failed to stat destination {normalized}")));
                }
            };
            if dest_absent {
                // Creating an absent PDF via overwrite=true uses the same pre-publication
                // sidecar ownership check and mandatory orphan cleanup as create-only mode
                // so a locked matching-hash orphan aborts cleanly before publishing `abs`.
                Self::check_create_sidecar_conflicts(&abs)?;
                Self::invalidate_sidecars_for(&abs)?;
            }
            staged
                .publish_replace(&abs)
                .with_context(|| format!("failed replacing {}", abs.display()))?;
            if !dest_absent {
                // Invalidate any previous sidecar metadata so stale character details are not advertised.
                let _ = Self::invalidate_sidecars_for(&abs);
            }
            sync_parent_dir(&abs);
        } else {
            if fs::symlink_metadata(&abs).is_ok() {
                return Err(anyhow::Error::new(SheetAlreadyExistsError {
                    path: normalized,
                    allow_overwrite_hint,
                }));
            }
            // Reject destinations whose sidecar path would collide with another existing
            // sheet's sidecar (e.g. pre-PR unstamped sidecar or shared legacy sidecar),
            // and clear true orphaned destination sidecars BEFORE atomic publication so
            // any removal error aborts cleanly without creating `abs` or attaching stale metadata.
            Self::check_create_sidecar_conflicts(&abs)?;
            Self::invalidate_sidecars_for(&abs)?;
            if let Err(err) = staged.publish_create_new(&abs) {
                if err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)
                    || abs.exists()
                {
                    return Err(anyhow::Error::new(SheetAlreadyExistsError {
                        path: normalized,
                        allow_overwrite_hint,
                    }));
                }
                return Err(err);
            }
            sync_parent_dir(&abs);
        }
        // Once the file has been published on disk, never fail the commit if a post-publish
        // stat/hash reread encounters an error; fall back to the exact pre-computed metadata
        // of the staged bytes that were just published.
        let committed_fallback = SheetEntry {
            path: normalized.clone(),
            name: abs
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| normalized.clone()),
            size_bytes: staged_size,
            sha256: staged_sha,
            modified_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            is_template: is_path_in_templates_dir(&self.root, &normalized)
                .unwrap_or_else(|_| is_template_path(&normalized)),
            has_state_sidecar: false,
            character_name: None,
            class_and_levels: None,
            level: None,
        };
        #[cfg(test)]
        if FAIL_POST_PUBLISH_READ_PATHS
            .lock()
            .unwrap()
            .contains_key(&abs)
        {
            return Ok(committed_fallback);
        }
        Ok(sheet_entry_from_path(&self.root, &abs).unwrap_or(committed_fallback))
    }

    pub fn prepare_template_copy(
        &self,
        template_rel: &str,
        character_name: &str,
    ) -> Result<(String, PathBuf, Vec<u8>, String)> {
        let dest_rel = normalize_new_character_path(character_name)?;
        let (dest_norm, dest_abs, src_norm) = {
            let _guard = self.lock.lock().unwrap();
            let (norm, abs) = self.resolve_safe_pdf_path(&dest_rel)?;
            if is_path_in_templates_dir(&self.root, &norm)? {
                bail!("character path cannot be inside templates/");
            }
            // Fast-fail before running any template startup/JavaScript when a sheet
            // already exists or its sidecar path collides with another existing sheet.
            if fs::symlink_metadata(&abs).is_ok() {
                return Err(anyhow::Error::new(SheetAlreadyExistsError {
                    path: norm,
                    allow_overwrite_hint: false,
                }));
            }
            Self::check_create_sidecar_conflicts(&abs)?;
            let (src_norm, _) = self.resolve_safe_pdf_path(template_rel)?;
            if !is_path_in_templates_dir(&self.root, &src_norm)? {
                bail!("source sheet must be a template inside templates/: {src_norm}");
            }
            (norm, abs, src_norm)
        };
        let (_, _, bytes, sha) = match self.read_sheet_bytes(&src_norm) {
            Ok(v) => v,
            Err(err)
                if err.chain().any(|cause| {
                    cause
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
                }) =>
            {
                return Err(anyhow::Error::new(TemplateNotFoundError { path: src_norm }));
            }
            Err(err) => return Err(err),
        };
        if bytes.is_empty() || bytes.len() > MAX_PDF_BYTES {
            bail!("template PDF must be between 1 byte and 64 MiB");
        }
        if !bytes.starts_with(b"%PDF-") {
            bail!("template file does not start with %PDF- header");
        }
        Ok((dest_norm, dest_abs, bytes, sha))
    }

    pub fn publish_new_sheet_bytes(&self, rel: &str, bytes: &[u8]) -> Result<SheetEntry> {
        if bytes.is_empty() || bytes.len() > MAX_PDF_BYTES {
            bail!("PDF upload must be between 1 byte and 64 MiB");
        }
        if !bytes.starts_with(b"%PDF-") {
            bail!("PDF file does not start with %PDF- header");
        }
        if self.is_template_resolved_path(rel)? {
            bail!("character path cannot be inside templates/");
        }
        let (dest_norm, mut staged) = self.start_staged_upload(rel)?;
        staged.write_chunk(bytes)?;
        // Unconditionally create-only (overwrite = false) so a racing writer's file
        // is never overwritten or deleted, and suppress the `overwrite=true` hint
        // because template creation does not accept overwrite.
        self.commit_staged_upload_inner(&dest_norm, staged, false, false)
    }

    pub fn create_sheet_from_template(
        &self,
        template_rel: &str,
        character_name: &str,
    ) -> Result<SheetEntry> {
        let (dest_norm, _, bytes, _) = self.prepare_template_copy(template_rel, character_name)?;
        self.publish_new_sheet_bytes(&dest_norm, &bytes)
    }

    #[cfg(test)]
    pub fn upload_sheet(&self, rel: &str, bytes: &[u8], overwrite: bool) -> Result<SheetEntry> {
        if bytes.is_empty() || bytes.len() > MAX_PDF_BYTES {
            bail!("PDF upload must be between 1 byte and 64 MiB");
        }
        if !bytes.starts_with(b"%PDF-") {
            bail!("uploaded file does not start with %PDF- header");
        }
        let (normalized, mut staged) = self.start_staged_upload(rel)?;
        staged.write_chunk(bytes)?;
        self.commit_staged_upload(&normalized, staged, overwrite)
    }

    pub fn write_sidecar_atomic(
        &self,
        rel: &str,
        expected_pdf_sha256: &str,
        state_sidecar: &Value,
    ) -> Result<()> {
        let _guard = self.lock.lock().unwrap();
        let (_normalized, abs) = self.resolve_safe_pdf_path(rel)?;
        let sidecar_path = Self::sidecar_path_for(&abs);
        Self::ensure_primary_sidecar_writable_for(&abs, &sidecar_path)?;
        let stamped = stamp_sidecar_meta(state_sidecar, expected_pdf_sha256, &abs);
        let mut pretty = serde_json::to_vec_pretty(&stamped)?;
        pretty.push(b'\n');
        let staged_sidecar = StagedFile::create(&sidecar_path, &pretty)?;

        let _commit_lock = acquire_store_lock(&self.root)?;
        Self::ensure_primary_sidecar_writable_for(&abs, &sidecar_path)?;
        let meta = match fs::symlink_metadata(&abs) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                bail!("conflict: sheet was deleted before sidecar retry");
            }
            Err(e) => return Err(e.into()),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            bail!("target sheet is not a regular file");
        }
        let current_bytes = read_bounded(&abs, MAX_PDF_BYTES)?;
        let current_sha = sha256_hex(&current_bytes);
        if current_sha != expected_pdf_sha256 {
            bail!("conflict: sheet changed externally on disk before sidecar retry");
        }
        staged_sidecar
            .publish(&sidecar_path)
            .with_context(|| format!("failed replacing {}", sidecar_path.display()))?;
        sync_parent_dir(&abs);
        Ok(())
    }

    pub fn save_sheet_atomic(
        &self,
        rel: &str,
        pdf_bytes: &[u8],
        expected_sha256: Option<&str>,
        state_sidecar: Option<&Value>,
        force: bool,
    ) -> Result<SaveResult> {
        let _guard = self.lock.lock().unwrap();
        if pdf_bytes.len() > MAX_PDF_BYTES {
            bail!("serialized PDF exceeds {} bytes", MAX_PDF_BYTES);
        }
        let (_normalized, abs) = self.resolve_safe_pdf_path(rel)?;
        let new_sha = sha256_hex(pdf_bytes);

        let check_expected = || -> Result<Option<SaveResult>> {
            if let Some(expected) = expected_sha256 {
                if !force {
                    let meta = match fs::symlink_metadata(&abs) {
                        Ok(m) => m,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            return Ok(Some(SaveResult::Conflict {
                                expected_sha256: expected.to_owned(),
                                current_sha256: "<deleted>".to_owned(),
                            }));
                        }
                        Err(e) => return Err(e.into()),
                    };
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        bail!("target sheet is not a regular file");
                    }
                    let current_bytes = read_bounded(&abs, MAX_PDF_BYTES)?;
                    let current_sha = sha256_hex(&current_bytes);
                    if current_sha != expected {
                        return Ok(Some(SaveResult::Conflict {
                            expected_sha256: expected.to_owned(),
                            current_sha256: current_sha,
                        }));
                    }
                }
            }
            Ok(None)
        };

        // Run initial expected-hash check BEFORE sidecar preflight so a deleted
        // or externally modified PDF reports Conflict instead of a sidecar error.
        if let Some(conflict) = check_expected()? {
            return Ok(conflict);
        }

        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)?;
        }

        // Validate and pre-stage sidecar BEFORE modifying the PDF; RAII guards
        // ensure staged files are always removed on any early return or error.
        let staged_sidecar = if let Some(sidecar) = state_sidecar {
            let sidecar_path = Self::sidecar_path_for(&abs);
            Self::ensure_primary_sidecar_writable_for(&abs, &sidecar_path)?;
            let stamped = stamp_sidecar_meta(sidecar, &new_sha, &abs);
            let mut pretty = serde_json::to_vec_pretty(&stamped)?;
            pretty.push(b'\n');
            let tmp = StagedFile::create(&sidecar_path, &pretty)?;
            Some((tmp, sidecar_path))
        } else {
            None
        };

        let staged_pdf = StagedFile::create(&abs, pdf_bytes)?;

        // Hold an advisory lock file during commit for cross-process coordination
        // (multiple server/CLI instances writing to the same store). Fail closed
        // if the lock cannot be acquired.
        let _commit_lock = acquire_store_lock(&self.root)?;
        if let Some(conflict) = check_expected()? {
            return Ok(conflict);
        }
        let dest_absent = match fs::symlink_metadata(&abs) {
            Ok(_) => false,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(err) => {
                return Err(anyhow::Error::new(err)
                    .context(format!("failed to stat destination {}", abs.display())));
            }
        };
        if dest_absent {
            // Recreating an absent PDF enforces both sidecar ownership conflicts and
            // mandatory orphan cleanup BEFORE publishing `abs` so an unremovable
            // matching-hash orphan aborts cleanly instead of attaching stale metadata.
            Self::check_create_sidecar_conflicts(&abs)?;
            Self::invalidate_sidecars_for(&abs)?;
        }
        if let Some((_, ref sidecar_path)) = staged_sidecar {
            Self::ensure_primary_sidecar_writable_for(&abs, sidecar_path)?;
        }

        staged_pdf
            .publish(&abs)
            .with_context(|| format!("failed replacing {}", abs.display()))?;

        let mut sidecar_written = false;
        if let Some((tmp, sidecar_path)) = staged_sidecar {
            if let Err(err) = tmp.publish(&sidecar_path) {
                sync_parent_dir(&abs);
                return Ok(SaveResult::PartialSidecarFailed {
                    sha256: new_sha,
                    size_bytes: pdf_bytes.len() as u64,
                    sidecar_error: format!("failed replacing {}: {err}", sidecar_path.display()),
                });
            }
            sidecar_written = true;
        }
        sync_parent_dir(&abs);
        Ok(SaveResult::Saved {
            sha256: new_sha,
            size_bytes: pdf_bytes.len() as u64,
            sidecar_written,
        })
    }

    pub fn git_status(&self) -> Result<GitStatus> {
        let guard = self.lock.lock().unwrap();
        let Some(cfg) = &self.git else {
            return Ok(GitStatus {
                enabled: false,
                repo_url: None,
                branch: None,
                head_sha: None,
                head_subject: None,
                dirty: false,
                changed_files: Vec::new(),
                ahead: 0,
                behind: 0,
                head_backed_up: false,
                last_conflict_branch: None,
                last_error: None,
            });
        };
        let head = self
            .run_git_allow_fail(cfg, &["rev-parse", "HEAD"])
            .ok()
            .filter(|s| !s.is_empty());
        let head_subject = if head.is_some() {
            self.run_git_allow_fail(cfg, &["log", "-1", "--format=%s"])
                .ok()
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let branch = self
            .run_git_allow_fail(cfg, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .filter(|s| !s.is_empty() && s != "HEAD")
            .or_else(|| Some(cfg.branch.clone()));
        let porcelain = self
            .run_git(cfg, &["status", "--porcelain"])
            .context("failed checking Git working tree status")?;
        let changed_files: Vec<String> = porcelain
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.trim().to_owned())
            .collect();
        let (ahead, behind) = self.ahead_behind(cfg);
        let dest_hash = self.destination_hash(cfg);
        let backup_marker = self.read_conflict_backup(cfg);
        let head_backed_up = head.as_deref().is_some_and(|h| {
            backup_marker
                .as_ref()
                .is_some_and(|m| m.sha == h && m.destination_hash == dest_hash)
        });
        let last_conflict_branch = guard.last_conflict_branch.clone().or_else(|| {
            if head_backed_up {
                backup_marker.as_ref().map(|m| m.branch.clone())
            } else {
                None
            }
        });
        Ok(GitStatus {
            enabled: true,
            repo_url: Some(redact_url(&cfg.repo_url)),
            branch,
            head_sha: head,
            head_subject,
            dirty: !changed_files.is_empty(),
            changed_files,
            ahead,
            behind,
            head_backed_up,
            last_conflict_branch,
            last_error: guard.last_error.clone(),
        })
    }

    /// Returns Git status, degrading gracefully to a status object carrying
    /// `last_error` when `git status` itself fails (e.g. a corrupt `.git/index`),
    /// so post-commit HTTP responses remain infallible once a sheet is saved or created.
    pub fn git_status_best_effort(&self) -> GitStatus {
        match self.git_status() {
            Ok(status) => status,
            Err(err) => {
                let (enabled, repo_url, branch) = match &self.git {
                    Some(cfg) => (
                        true,
                        Some(redact_url(&cfg.repo_url)),
                        Some(cfg.branch.clone()),
                    ),
                    None => (false, None, None),
                };
                GitStatus {
                    enabled,
                    repo_url,
                    branch,
                    head_sha: None,
                    head_subject: None,
                    dirty: enabled,
                    changed_files: Vec::new(),
                    ahead: 0,
                    behind: 0,
                    head_backed_up: false,
                    last_conflict_branch: None,
                    last_error: Some(format!("git status unavailable: {err:#}")),
                }
            }
        }
    }

    pub fn git_pull(&self) -> Result<PullResult> {
        let mut guard = self.lock.lock().unwrap();
        let Some(cfg) = &self.git else {
            return Ok(PullResult {
                updated: false,
                dirty: false,
                old_head: None,
                new_head: None,
                message: "Git storage is not enabled".into(),
            });
        };
        let _pull_lock = acquire_store_lock(&self.root)?;
        if let Err(err) = self.validate_checkout_state(cfg) {
            guard.last_error = Some(format!("{err:#}"));
            return Err(err);
        }
        let old_head = self
            .run_git_allow_fail(cfg, &["rev-parse", "HEAD"])
            .ok()
            .filter(|s| !s.is_empty());
        let porcelain = match self.run_git(cfg, &["status", "--porcelain"]) {
            Ok(out) => out,
            Err(err) => {
                guard.last_error = Some(format!("{err:#}"));
                return Err(err).context("failed checking Git working tree status before pull");
            }
        };
        if !porcelain.trim().is_empty() {
            return Ok(PullResult {
                updated: false,
                dirty: true,
                old_head: old_head.clone(),
                new_head: old_head,
                message: "Working tree has uncommitted local changes; sync before pulling".into(),
            });
        }
        if let Err(err) = self.run_git(cfg, &["fetch", "--", &cfg.remote, &cfg.branch]) {
            let msg = format!("{err:#}");
            if msg.contains("couldn't find remote ref") {
                guard.last_error = None;
                return Ok(PullResult {
                    updated: false,
                    dirty: false,
                    old_head: old_head.clone(),
                    new_head: old_head,
                    message: format!("Remote branch {} does not exist yet", cfg.branch),
                });
            }
            guard.last_error = Some(msg);
            return Err(err);
        }
        // Revalidate checkout branch before mutating HEAD/working tree.
        if let Err(err) = self.validate_checkout_state(cfg) {
            guard.last_error = Some(format!("{err:#}"));
            return Err(err);
        }
        // Use the exact commit fetched into FETCH_HEAD rather than assuming the
        // remote refspec wrote to `<remote>/<branch>`.
        let fetched_ref = match self.run_git(cfg, &["rev-parse", "--verify", "FETCH_HEAD"]) {
            Ok(sha) if !sha.is_empty() => sha,
            Ok(_) => {
                let err = anyhow!("FETCH_HEAD was empty after fetching {}", cfg.branch);
                guard.last_error = Some(format!("{err:#}"));
                return Err(err);
            }
            Err(err) => {
                guard.last_error = Some(format!("{err:#}"));
                return Err(err);
            }
        };
        let pull_res = if old_head.is_none() {
            self.run_git(cfg, &["checkout", "-B", &cfg.branch, &fetched_ref])
        } else {
            self.run_git(
                cfg,
                &["merge", "--ff-only", "--no-overwrite-ignore", &fetched_ref],
            )
        };
        if let Err(err) = pull_res {
            let msg = format!("{err:#}");
            guard.last_error = Some(msg);
            return Err(err);
        }
        guard.last_error = None;
        let new_head = self
            .run_git_allow_fail(cfg, &["rev-parse", "HEAD"])
            .ok()
            .filter(|s| !s.is_empty());
        let updated = old_head != new_head;
        if updated {
            self.clear_conflict_backup(cfg);
            guard.last_conflict_branch = None;
        }
        Ok(PullResult {
            updated,
            dirty: false,
            old_head,
            new_head,
            message: if updated {
                "Pulled latest changes from remote".into()
            } else {
                "Already up to date".into()
            },
        })
    }

    pub fn git_sync(&self, commit_message: &str) -> Result<SyncResult> {
        let mut guard = self.lock.lock().unwrap();
        let Some(cfg) = &self.git else {
            bail!("Git storage is not enabled");
        };
        // Hold the cross-process store lock across branch validation, pre-stage
        // validation, staging, commit, and immutable commit-SHA capture so another
        // process cannot publish a mixed PDF/sidecar pair or switch branches mid-sync.
        let commit_lock = acquire_store_lock(&self.root)?;
        if let Err(err) = self.validate_checkout_state(cfg) {
            guard.last_error = Some(format!("{err:#}"));
            return Err(err);
        }

        // Refuse to sweep unrelated pre-staged non-sheet files (including the old
        // path of a staged rename) into a sheet sync commit.
        let pre_staged = self.run_git_raw(
            cfg,
            &["diff", "--cached", "--name-only", "-z", "--no-renames"],
        )?;
        let unrelated: Vec<&str> = pre_staged
            .split('\0')
            .filter(|p| !p.is_empty() && !is_sheet_or_sidecar_path(p))
            .collect();
        if !unrelated.is_empty() {
            bail!(
                "refusing to sync with unrelated staged files in Git index: {}",
                unrelated.join(", ")
            );
        }

        // Stage ONLY non-ignored PDF sheets, state sidecars, and deletions of tracked sheets/sidecars.
        let mut sheet_paths = Vec::new();
        collect_stageable_paths(&self.root, &self.root, &mut sheet_paths)?;
        let mut stage_paths = self.filter_non_ignored_paths(cfg, sheet_paths)?;

        // Include tracked deletions strictly for sheet PDFs and sidecars.
        let deleted = self.run_git_raw(cfg, &["ls-files", "-d", "-z"])?;
        for p in deleted.split('\0') {
            if !p.is_empty() && is_sheet_or_sidecar_path(p) && !stage_paths.iter().any(|s| s == p) {
                stage_paths.push(p.to_owned());
            }
        }

        if !stage_paths.is_empty() {
            let mut add_args: Vec<&str> = vec!["add", "--all", "--"];
            for p in &stage_paths {
                add_args.push(p.as_str());
            }
            self.run_git(cfg, &add_args)?;
        }

        let staged = self.run_git_raw(
            cfg,
            &["diff", "--cached", "--name-only", "-z", "--no-renames"],
        )?;
        let mut committed = false;
        if staged.split('\0').any(|p| !p.is_empty()) {
            let msg = if commit_message.trim().is_empty() {
                "Update MPMB character sheet"
            } else {
                commit_message.trim()
            };
            self.run_git(cfg, &["commit", "-m", msg])?;
            committed = true;
        }

        // Revalidate checkout state and capture the exact immutable commit SHA
        // for `refs/heads/<cfg.branch>` WHILE still holding `commit_lock`.
        if let Err(err) = self.validate_checkout_state(cfg) {
            guard.last_error = Some(format!("{err:#}"));
            return Err(err);
        }
        let branch_ref = format!("refs/heads/{}", cfg.branch);
        let commit_sha = self
            .run_git_allow_fail(cfg, &["rev-parse", "--verify", &branch_ref])
            .ok()
            .filter(|s| !s.is_empty());

        // Release the cross-process file lock before network push so saves on
        // another process are not blocked across slow remote pushes.
        drop(commit_lock);

        let Some(sha) = commit_sha else {
            guard.last_error = None;
            return Ok(SyncResult {
                status: "clean".into(),
                committed: false,
                pushed: false,
                commit_sha: None,
                branch: cfg.branch.clone(),
                conflict_branch: None,
                message: "No sheets to commit yet".into(),
            });
        };

        // Push the captured immutable commit SHA (never symbolic HEAD) so an
        // external branch switch after commit cannot publish another branch.
        let target_refspec = format!("{sha}:refs/heads/{}", cfg.branch);
        match self.run_git(cfg, &["push", &cfg.remote, &target_refspec]) {
            Ok(_) => {
                self.clear_conflict_backup(cfg);
                guard.last_error = None;
                guard.last_conflict_branch = None;
                Ok(SyncResult {
                    status: if committed { "synced" } else { "up_to_date" }.into(),
                    committed,
                    pushed: true,
                    commit_sha: Some(sha),
                    branch: cfg.branch.clone(),
                    conflict_branch: None,
                    message: if committed {
                        format!("Committed and pushed to {}", cfg.branch)
                    } else {
                        format!("Pushed cleanly to {}", cfg.branch)
                    },
                })
            }
            Err(push_err) => {
                let err_text = format!("{push_err:#}");
                let is_divergence = err_text.contains("non-fast-forward")
                    || err_text.contains("[rejected]")
                    || err_text.contains("fetch first")
                    || err_text.contains("Updates were rejected");
                if is_divergence {
                    // Deduplicate backups by immutable commit SHA AND destination
                    // remote/branch identity: if this exact commit is already preserved
                    // on this remote's conflict branch, reuse it rather than creating
                    // unbounded duplicate backup refs.
                    let dest_hash = self.destination_hash(cfg);
                    if let Some(existing) = self.read_conflict_backup(cfg) {
                        if existing.sha == sha
                            && existing.destination_hash == dest_hash
                            && self.remote_branch_matches_sha(cfg, &existing.branch, &sha)
                                == Some(true)
                        {
                            guard.last_conflict_branch = Some(existing.branch.clone());
                            guard.last_error = Some(format!(
                                "Remote {} diverged; local edits already saved on branch {}",
                                cfg.branch, existing.branch
                            ));
                            return Ok(SyncResult {
                                status: "conflict_branch".into(),
                                committed,
                                pushed: true,
                                commit_sha: Some(sha),
                                branch: cfg.branch.clone(),
                                conflict_branch: Some(existing.branch.clone()),
                                message: format!(
                                    "Remote {} changed elsewhere; your session is already backed up on {}",
                                    cfg.branch, existing.branch
                                ),
                            });
                        }
                    }
                    let host = hostname_slug();
                    let ts_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let short_sha = &sha[..sha.len().min(7)];
                    let seq = CONFLICT_SEQ.fetch_add(1, Ordering::Relaxed);
                    let conflict_branch =
                        format!("{}/{host}-{ts_ms}-{short_sha}-{seq}", cfg.conflict_prefix);
                    let conflict_refspec = format!("{sha}:refs/heads/{conflict_branch}");
                    self.run_git(cfg, &["push", &cfg.remote, &conflict_refspec])
                        .with_context(|| {
                            format!(
                                "primary push rejected and fallback push to {conflict_branch} failed"
                            )
                        })?;
                    self.write_conflict_backup(cfg, &sha, &conflict_branch);
                    guard.last_conflict_branch = Some(conflict_branch.clone());
                    guard.last_error = Some(format!(
                        "Remote {} diverged; saved local edits to branch {}",
                        cfg.branch, conflict_branch
                    ));
                    return Ok(SyncResult {
                        status: "conflict_branch".into(),
                        committed,
                        pushed: true,
                        commit_sha: Some(sha),
                        branch: cfg.branch.clone(),
                        conflict_branch: Some(conflict_branch.clone()),
                        message: format!(
                            "Remote {} changed elsewhere; safely pushed your session to {}",
                            cfg.branch, conflict_branch
                        ),
                    });
                }
                guard.last_error = Some(err_text);
                Err(push_err)
            }
        }
    }

    pub fn git_history(&self, rel: Option<&str>, limit: usize) -> Result<Vec<CommitInfo>> {
        let _guard = self.lock.lock().unwrap();
        let Some(cfg) = &self.git else {
            return Ok(Vec::new());
        };
        let limit_str = limit.clamp(1, 100).to_string();
        let mut args = vec![
            "log".to_owned(),
            "-n".to_owned(),
            limit_str,
            "--format=%H\x1f%h\x1f%cI\x1f%an\x1f%s".to_owned(),
        ];
        if let Some(rel) = rel.filter(|s| !s.trim().is_empty()) {
            let (norm, _) = self.resolve_safe_pdf_path(rel)?;
            args.push("--".into());
            args.push(norm);
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let Ok(out) = self.run_git_allow_fail(cfg, &arg_refs) else {
            return Ok(Vec::new());
        };
        let mut commits = Vec::new();
        for line in out.lines() {
            let parts: Vec<&str> = line.split('\x1f').collect();
            if parts.len() == 5 {
                commits.push(CommitInfo {
                    sha: parts[0].to_owned(),
                    short_sha: parts[1].to_owned(),
                    date: parts[2].to_owned(),
                    author: parts[3].to_owned(),
                    subject: parts[4].to_owned(),
                });
            }
        }
        Ok(commits)
    }

    fn bootstrap_git(&self) -> Result<()> {
        let mut guard = self.lock.lock().unwrap();
        let cfg = self.git.as_ref().unwrap();
        let git_dir = self.root.join(".git");
        if !git_dir.exists() {
            let is_empty = fs::read_dir(&self.root)?.next().is_none();
            if is_empty {
                let clone_res = self.run_git_in(
                    None,
                    cfg,
                    &[
                        "clone",
                        "--origin",
                        &cfg.remote,
                        "--branch",
                        &cfg.branch,
                        &cfg.repo_url,
                        self.root.to_str().context("non-UTF8 store path")?,
                    ],
                );
                if clone_res.is_err() {
                    // Empty remote or brand-new branch: initialize locally and wire origin.
                    self.run_git(cfg, &["init", "-b", &cfg.branch])?;
                    let _ = self
                        .run_git_allow_fail(cfg, &["remote", "add", &cfg.remote, &cfg.repo_url]);
                    if let Err(err) = self.run_git(cfg, &["fetch", &cfg.remote]) {
                        guard.last_error = Some(format!("Initial fetch deferred: {err:#}"));
                    } else {
                        let remote_ref = format!("{}/{}", cfg.remote, cfg.branch);
                        if self
                            .run_git_allow_fail(cfg, &["rev-parse", "--verify", &remote_ref])
                            .is_ok()
                        {
                            let _ =
                                self.run_git(cfg, &["checkout", "-B", &cfg.branch, &remote_ref]);
                        }
                    }
                }
            } else {
                self.run_git(cfg, &["init", "-b", &cfg.branch])?;
                let _ =
                    self.run_git_allow_fail(cfg, &["remote", "add", &cfg.remote, &cfg.repo_url]);
            }
        } else {
            // Verify active branch matches configured branch on existing checkouts.
            self.validate_branch(cfg)?;
            let existing = self
                .run_git_allow_fail(cfg, &["remote", "get-url", &cfg.remote])
                .ok();
            if existing.as_deref() != Some(cfg.repo_url.as_str()) {
                if existing.is_some() {
                    self.run_git(cfg, &["remote", "set-url", &cfg.remote, &cfg.repo_url])?;
                } else {
                    self.run_git(cfg, &["remote", "add", &cfg.remote, &cfg.repo_url])?;
                }
                // Remote destination changed: discard conflict backup markers and
                // stale remote-tracking refs from the previous remote so startup
                // sync and ahead/behind accurately target the new destination.
                self.clear_conflict_backup(cfg);
                guard.last_conflict_branch = None;
                self.clear_remote_tracking_refs(cfg);
                let _ = self.run_git_allow_fail(cfg, &["fetch", "--prune", &cfg.remote]);
            }
            // Fail closed if an explicit push URL still points to a different repository.
            self.validate_remote_urls(cfg)?;
            // Revalidate any persisted backup marker against the configured
            // destination remote so a wiped/replaced remote does not suppress sync.
            if let Some(marker) = self.read_conflict_backup(cfg) {
                if marker.destination_hash != self.destination_hash(cfg)
                    || self.remote_branch_matches_sha(cfg, &marker.branch, &marker.sha)
                        == Some(false)
                {
                    self.clear_conflict_backup(cfg);
                    guard.last_conflict_branch = None;
                }
            }
        }
        self.run_git(cfg, &["config", "user.name", &cfg.author_name])?;
        self.run_git(cfg, &["config", "user.email", &cfg.author_email])?;
        // Disable CRLF line-ending conversion so Git on Windows never corrupts binary PDF bytes.
        self.run_git(cfg, &["config", "core.autocrlf", "false"])?;
        // Keep hidden temporary staging/lock files untracked even if a crash ever left one behind.
        let exclude = self.root.join(".git/info/exclude");
        if let Ok(mut existing) = fs::read_to_string(&exclude) {
            let mut changed = false;
            for pattern in [
                format!("{STAGING_PREFIX}*{STAGING_SUFFIX}"),
                ".mpmb-store.lock".to_owned(),
            ] {
                if !existing.lines().any(|l| l.trim() == pattern) {
                    if !existing.ends_with('\n') && !existing.is_empty() {
                        existing.push('\n');
                    }
                    existing.push_str(&pattern);
                    existing.push('\n');
                    changed = true;
                }
            }
            if changed {
                let _ = fs::write(&exclude, existing);
            }
        }
        Ok(())
    }

    fn validate_branch(&self, cfg: &GitConfig) -> Result<()> {
        let active_branch = self
            .run_git_allow_fail(cfg, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()
            .filter(|s| !s.is_empty());
        match active_branch.as_deref() {
            Some(b) if b == cfg.branch => Ok(()),
            Some(b) => bail!(
                "Git checkout is on branch '{}' instead of configured branch '{}'",
                b,
                cfg.branch
            ),
            None => bail!(
                "Git checkout has a detached HEAD instead of configured branch '{}'",
                cfg.branch
            ),
        }
    }

    fn validate_remote_urls(&self, cfg: &GitConfig) -> Result<()> {
        let fetch_url = self
            .run_git_allow_fail(cfg, &["remote", "get-url", &cfg.remote])
            .ok()
            .filter(|s| !s.is_empty());
        if fetch_url.as_deref() != Some(cfg.repo_url.as_str()) {
            bail!(
                "remote '{}' fetch URL '{}' differs from configured repo '{}'",
                cfg.remote,
                fetch_url.as_deref().map(redact_url).unwrap_or_default(),
                redact_url(&cfg.repo_url)
            );
        }
        if let Ok(push_urls) =
            self.run_git_allow_fail(cfg, &["remote", "get-url", "--push", "--all", &cfg.remote])
        {
            for push_url in push_urls.lines().map(str::trim).filter(|s| !s.is_empty()) {
                if push_url != cfg.repo_url {
                    bail!(
                        "remote '{}' has explicit push URL '{}' differing from configured repo '{}'",
                        cfg.remote,
                        redact_url(push_url),
                        redact_url(&cfg.repo_url)
                    );
                }
            }
        }
        Ok(())
    }

    fn validate_checkout_state(&self, cfg: &GitConfig) -> Result<()> {
        self.validate_branch(cfg)?;
        self.validate_remote_urls(cfg)?;
        Ok(())
    }

    fn filter_non_ignored_paths(&self, cfg: &GitConfig, paths: Vec<String>) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        // Query tracked and non-ignored untracked files via NUL-delimited ls-files.
        // This avoids both stdin/stdout pipe deadlocks and Git pathspec-magic parsing
        // on literal filenames such as `:(glob)hero.pdf`.
        let listed = self.run_git_raw(
            cfg,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )?;
        let eligible: HashSet<&str> = listed.split('\0').filter(|s| !s.is_empty()).collect();
        Ok(paths
            .into_iter()
            .filter(|p| eligible.contains(p.as_str()))
            .collect())
    }

    fn destination_hash(&self, cfg: &GitConfig) -> String {
        // Hash remote name, target branch, and credential-stripped URL so no raw
        // URL or token is ever written into the backup marker file.
        let safe_url = redact_url(&cfg.repo_url);
        let identity = format!("{}\0{}\0{safe_url}", cfg.remote, cfg.branch);
        sha256_hex(identity.as_bytes())
    }

    fn clear_remote_tracking_refs(&self, cfg: &GitConfig) {
        let prefix = format!("refs/remotes/{}", cfg.remote);
        let Ok(refs) =
            self.run_git_allow_fail(cfg, &["for-each-ref", "--format=%(refname)", &prefix])
        else {
            return;
        };
        for r in refs.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let _ = self.run_git_allow_fail(cfg, &["update-ref", "-d", r]);
        }
    }

    fn conflict_backup_marker_path(&self, cfg: &GitConfig) -> Option<PathBuf> {
        let git_dir = self
            .run_git_allow_fail(cfg, &["rev-parse", "--git-dir"])
            .ok()
            .filter(|s| !s.is_empty())?;
        let dir_path = PathBuf::from(git_dir);
        let resolved = if dir_path.is_absolute() {
            dir_path
        } else {
            self.root.join(dir_path)
        };
        Some(resolved.join("mpmb-conflict-backup.json"))
    }

    fn read_conflict_backup(&self, cfg: &GitConfig) -> Option<ConflictBackupMarker> {
        let path = self.conflict_backup_marker_path(cfg)?;
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_conflict_backup(&self, cfg: &GitConfig, sha: &str, branch: &str) {
        let Some(path) = self.conflict_backup_marker_path(cfg) else {
            return;
        };
        let marker = ConflictBackupMarker {
            sha: sha.to_owned(),
            branch: branch.to_owned(),
            destination_hash: self.destination_hash(cfg),
        };
        if let Ok(bytes) = serde_json::to_vec(&marker) {
            let _ = write_file_atomic_replace(&path, &bytes);
        }
    }

    fn clear_conflict_backup(&self, cfg: &GitConfig) {
        if let Some(path) = self.conflict_backup_marker_path(cfg) {
            let _ = fs::remove_file(path);
        }
    }

    /// Checks whether `refs/heads/<branch>` on `cfg.remote` points to `sha`.
    /// Returns `Some(true)` if confirmed, `Some(false)` if remote responded and
    /// does not contain the matching ref, or `None` if remote is unreachable.
    fn remote_branch_matches_sha(&self, cfg: &GitConfig, branch: &str, sha: &str) -> Option<bool> {
        let ref_name = format!("refs/heads/{branch}");
        let out = self
            .run_git_allow_fail(cfg, &["ls-remote", "--heads", &cfg.remote, &ref_name])
            .ok()?;
        Some(out.lines().any(|line| {
            let mut parts = line.split_whitespace();
            parts.next() == Some(sha) && parts.next() == Some(ref_name.as_str())
        }))
    }

    fn ahead_behind(&self, cfg: &GitConfig) -> (usize, usize) {
        let remote_ref = format!("{}/{}", cfg.remote, cfg.branch);
        let range = format!("{remote_ref}...HEAD");
        if let Ok(out) =
            self.run_git_allow_fail(cfg, &["rev-list", "--left-right", "--count", &range])
        {
            let mut parts = out.split_whitespace();
            let behind = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let ahead = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            return (ahead, behind);
        }
        // Remote tracking ref may not exist yet (e.g. local commits before first successful push).
        if let Ok(count) = self.run_git_allow_fail(cfg, &["rev-list", "--count", "HEAD"]) {
            if let Ok(ahead) = count.trim().parse::<usize>() {
                return (ahead, 0);
            }
        }
        (0, 0)
    }

    fn run_git(&self, cfg: &GitConfig, args: &[&str]) -> Result<String> {
        self.run_git_in(Some(&self.root), cfg, args)
    }

    fn run_git_raw(&self, cfg: &GitConfig, args: &[&str]) -> Result<String> {
        self.run_git_in_raw(Some(&self.root), cfg, args)
    }

    fn run_git_allow_fail(&self, cfg: &GitConfig, args: &[&str]) -> Result<String> {
        self.run_git_in(Some(&self.root), cfg, args)
    }

    fn prepare_git_cmd(
        &self,
        cwd: Option<&Path>,
        cfg: &GitConfig,
        args: &[&str],
    ) -> Result<Command> {
        let mut cmd = Command::new("git");
        for key in GIT_ENV_SCRUB_KEYS {
            cmd.env_remove(key);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Put each Git invocation in its own process group so timeout
            // teardown can terminate transport grandchildren holding pipes open.
            cmd.process_group(0);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        // Treat path arguments literally for commands that interpret pathspec magic
        // (so filenames like `:hero.pdf` or `:(glob)hero.pdf` work reliably).
        if matches!(args.first().copied(), Some("add" | "log")) {
            cmd.arg("--literal-pathspecs");
        }
        // Disable CRLF conversion on every Git invocation (including initial clone)
        // so Windows Git checkouts preserve exact binary PDF bytes and SHA-256 hashes.
        cmd.arg("-c").arg("core.autocrlf=false");
        // Kubernetes local-path PVCs are commonly owned by root:<fsGroup> while
        // the server runs non-root (uid 1000). Scope safe.directory explicitly
        // to the configured store root (and local repo path if applicable).
        cmd.arg("-c")
            .arg(format!("safe.directory={}", self.root.display()));
        if Path::new(&cfg.repo_url).is_absolute() {
            cmd.arg("-c")
                .arg(format!("safe.directory={}", cfg.repo_url));
        }
        cmd.args(args);
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env("GIT_AUTHOR_NAME", &cfg.author_name);
        cmd.env("GIT_AUTHOR_EMAIL", &cfg.author_email);
        cmd.env("GIT_COMMITTER_NAME", &cfg.author_name);
        cmd.env("GIT_COMMITTER_EMAIL", &cfg.author_email);

        if let Some(ssh_key) = &cfg.ssh_key {
            let mut ssh_cmd = format!(
                "ssh -i {} -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=15",
                shell_quote(ssh_key.to_string_lossy().as_ref())
            );
            if let Some(kh) = &cfg.ssh_known_hosts {
                ssh_cmd.push_str(&format!(
                    " -o StrictHostKeyChecking=yes -o UserKnownHostsFile={}",
                    shell_quote(kh.to_string_lossy().as_ref())
                ));
            } else {
                ssh_cmd.push_str(" -o StrictHostKeyChecking=accept-new");
            }
            cmd.env("GIT_SSH_COMMAND", ssh_cmd);
        }
        Ok(cmd)
    }

    fn run_git_in(&self, cwd: Option<&Path>, cfg: &GitConfig, args: &[&str]) -> Result<String> {
        Ok(self.run_git_in_raw(cwd, cfg, args)?.trim().to_owned())
    }

    fn run_git_in_raw(&self, cwd: Option<&Path>, cfg: &GitConfig, args: &[&str]) -> Result<String> {
        let mut cmd = self.prepare_git_cmd(cwd, cfg, args)?;

        // For HTTPS tokens, pass credentials via a transient GIT_ASKPASS script
        // so the token is never written into .git/config or command arguments.
        let mut askpass_guard: Option<TempAskPass> = None;
        if let Some(token) = &cfg.https_token {
            if !token.is_empty() {
                let helper = TempAskPass::create(token)?;
                cmd.env("GIT_ASKPASS", &helper.path);
                cmd.env("MPMB_GIT_ASKPASS_TOKEN", token);
                askpass_guard = Some(helper);
            }
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd
            .spawn()
            .with_context(|| format!("failed to execute git {}", args.join(" ")))?;
        let label = format!("git {}", args.first().copied().unwrap_or(""));
        let output =
            wait_child_with_timeout(child, Duration::from_secs(cfg.timeout_secs.max(1)), &label)?;
        drop(askpass_guard);

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            bail!(
                "git {} failed ({}): {}",
                args.first().copied().unwrap_or(""),
                output.status,
                redact_secrets(&detail, cfg.https_token.as_deref())
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

struct TempAskPass {
    path: PathBuf,
}

impl TempAskPass {
    fn create(_token: &str) -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "mpmb-git-askpass-{}-{nanos}.sh",
            std::process::id()
        ));
        let script = "#!/bin/sh\ncase \"$1\" in\n*Username*) printf '%s\\n' 'x-access-token' ;;\n*) printf '%s\\n' \"$MPMB_GIT_ASKPASS_TOKEN\" ;;\nesac\n";
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o700)
                .open(&path)?;
            file.write_all(script.as_bytes())?;
        }
        #[cfg(not(unix))]
        {
            fs::write(&path, script)?;
        }
        Ok(Self { path })
    }
}

impl Drop for TempAskPass {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sha256_file_bounded(path: &Path, max_bytes: usize) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: usize = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n);
        if total > max_bytes {
            bail!("file {} exceeds {} byte limit", path.display(), max_bytes);
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // Signal the child's dedicated process group directly via POSIX kill(2)
        // with SIGKILL (9) so transport grandchildren holding output pipes open
        // are terminated immediately without spawning an external binary.
        if let Ok(pgid) = i32::try_from(child.id()) {
            if pgid > 0 {
                // SAFETY: POSIX kill(-pgid, SIGKILL) with pgid > 0 targets only
                // the child's own process group created via `process_group(0)`.
                unsafe {
                    kill(-pgid, 9);
                }
            }
        }
    }
    let _ = child.kill();
    // Bound the reap step so an unkillable child (e.g. kernel D-state) cannot
    // hold the store mutex indefinitely past the Git deadline.
    let reap_deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < reap_deadline {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn wait_child_with_timeout(
    mut child: std::process::Child,
    timeout: Duration,
    label: &str,
) -> Result<std::process::Output> {
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stdout_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = out_tx.send(buf);
    });
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stderr_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = err_tx.send(buf);
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                if Instant::now() >= deadline {
                    kill_process_tree(&mut child);
                    bail!("{label} timed out after {}s", timeout.as_secs());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    };
    let rem_out = deadline.saturating_duration_since(Instant::now());
    let stdout = match out_rx.recv_timeout(rem_out) {
        Ok(buf) => buf,
        Err(_) => {
            kill_process_tree(&mut child);
            bail!(
                "{label} stdout collection timed out after {}s",
                timeout.as_secs()
            );
        }
    };
    let rem_err = deadline.saturating_duration_since(Instant::now());
    let stderr = match err_rx.recv_timeout(rem_err) {
        Ok(buf) => buf,
        Err(_) => {
            kill_process_tree(&mut child);
            bail!(
                "{label} stderr collection timed out after {}s",
                timeout.as_secs()
            );
        }
    };
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut buf = Vec::new();
    let mut limited = Read::by_ref(&mut file).take((max_bytes as u64).saturating_add(1));
    limited.read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        bail!("file {} exceeds {} byte limit", path.display(), max_bytes);
    }
    Ok(buf)
}

fn is_sheet_or_sidecar_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".pdf") || lower.ends_with(".state.json")
}

fn stamp_sidecar_meta(sidecar: &Value, pdf_sha256: &str, pdf_path: &Path) -> Value {
    let mut stamped = sidecar.clone();
    if let Some(obj) = stamped.as_object_mut() {
        obj.insert("pdfSha256".to_owned(), Value::String(pdf_sha256.to_owned()));
        let resolved_name: Option<std::ffi::OsString> = {
            #[cfg(windows)]
            {
                canonical_dir_entry_name(pdf_path).ok()
            }
            #[cfg(target_os = "linux")]
            {
                canonical_linux_dir_entry_name(pdf_path)
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                None
            }
        };
        let file_name_os = resolved_name.as_deref().or_else(|| pdf_path.file_name());
        if let Some(file_name) = file_name_os.and_then(|s| s.to_str()) {
            obj.insert(
                "pdfFileName".to_owned(),
                Value::String(file_name.to_owned()),
            );
        }
    }
    stamped
}

fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
}

struct StoreFileLock {
    _file: fs::File,
}

fn acquire_store_lock(root: &Path) -> Result<StoreFileLock> {
    let lock_path = root.join(".mpmb-store.lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("failed to open store lock {}", lock_path.display()))?;
    file.lock()
        .with_context(|| format!("failed to acquire store lock {}", lock_path.display()))?;
    Ok(StoreFileLock { _file: file })
}

struct StagedFile {
    path: Option<PathBuf>,
}

impl StagedFile {
    fn create(target: &Path, bytes: &[u8]) -> Result<Self> {
        Ok(Self {
            path: Some(stage_temp_file(target, bytes)?),
        })
    }

    fn publish(mut self, dest: &Path) -> std::io::Result<()> {
        let src = self.path.take().expect("staged file already consumed");
        match fs::rename(&src, dest) {
            Ok(()) => Ok(()),
            Err(err) => {
                let _ = fs::remove_file(&src);
                Err(err)
            }
        }
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

/// Bounded streaming staging file for HTTP PDF uploads so concurrent uploads
/// do not buffer entire 64 MiB payloads in server RAM.
pub struct StagedUpload {
    path: Option<PathBuf>,
    file: Option<fs::File>,
    size: usize,
    header: Vec<u8>,
    hasher: Sha256,
}

impl StagedUpload {
    fn create(target: &Path) -> Result<Self> {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(
            "{STAGING_PREFIX}{pid}-{nanos}-{seq}{STAGING_SUFFIX}"
        ));
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .with_context(|| format!("failed to create staging file {}", tmp.display()))?;
        Ok(Self {
            path: Some(tmp),
            file: Some(file),
            size: 0,
            header: Vec::with_capacity(5),
            hasher: Sha256::new(),
        })
    }

    pub fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let next_size = self.size.saturating_add(chunk.len());
        if next_size > MAX_PDF_BYTES {
            bail!("PDF upload exceeds 64 MiB limit");
        }
        if self.header.len() < 5 {
            let need = 5 - self.header.len();
            let take = need.min(chunk.len());
            self.header.extend_from_slice(&chunk[..take]);
            if self.header.len() == 5 && !self.header.starts_with(b"%PDF-") {
                bail!("uploaded file does not start with %PDF- header");
            }
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| anyhow!("upload staging file already finalized"))?;
        file.write_all(chunk)?;
        self.hasher.update(chunk);
        self.size = next_size;
        Ok(())
    }

    fn staged_size_and_sha256(&self) -> (u64, String) {
        let digest = self.hasher.clone().finalize();
        let mut out = String::with_capacity(digest.len() * 2);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut out, "{b:02x}");
        }
        (self.size as u64, out)
    }

    fn finish(&mut self) -> Result<()> {
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        if self.size == 0 || self.size > MAX_PDF_BYTES {
            bail!("PDF upload must be between 1 byte and 64 MiB");
        }
        if !self.header.starts_with(b"%PDF-") {
            bail!("uploaded file does not start with %PDF- header");
        }
        Ok(())
    }

    fn validate_pdf(&self) -> Result<()> {
        let staged_path = self
            .path
            .as_deref()
            .ok_or_else(|| anyhow!("staged upload path missing"))?;
        crate::pdf::Pdf::open(staged_path)
            .context("uploaded file is not a valid readable AcroForm PDF")?;
        Ok(())
    }

    fn publish_replace(mut self, dest: &Path) -> std::io::Result<()> {
        let src = self.path.take().expect("staged upload already consumed");
        match fs::rename(&src, dest) {
            Ok(()) => Ok(()),
            Err(err) => {
                let _ = fs::remove_file(&src);
                Err(err)
            }
        }
    }

    fn publish_create_new(mut self, dest: &Path) -> Result<()> {
        let src = self.path.take().expect("staged upload already consumed");
        let res = publish_file_create_new_atomic(&src, dest);
        // On Unix, `hard_link` leaves `src` linked so we always unlink it; on Windows,
        // `MoveFileExW` consumes `src` on success so we only clean it up on failure.
        #[cfg(unix)]
        let _ = fs::remove_file(&src);
        #[cfg(not(unix))]
        if res.is_err() {
            let _ = fs::remove_file(&src);
        }
        res.with_context(|| format!("failed creating {}", dest.display()))?;
        Ok(())
    }
}

#[cfg(unix)]
fn publish_file_create_new_atomic(src: &Path, dest: &Path) -> std::io::Result<()> {
    // POSIX link(2) is atomic, same-filesystem, never replaces an existing destination
    // (returns AlreadyExists), and never exposes partial bytes at `dest`.
    fs::hard_link(src, dest)
}

#[cfg(windows)]
fn publish_file_create_new_atomic(src: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dest_w: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
    if src_w[..src_w.len() - 1].contains(&0) || dest_w[..dest_w.len() - 1].contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path contains interior NUL character",
        ));
    }
    // dwFlags = 0: same-volume atomic rename with neither MOVEFILE_REPLACE_EXISTING nor
    // MOVEFILE_COPY_ALLOWED. Works on NTFS/ReFS/FAT32/exFAT/SMB, fails with
    // ERROR_ALREADY_EXISTS if `dest` exists, and never copies partial bytes into `dest`.
    // SAFETY: `src_w` and `dest_w` are valid NUL-terminated UTF-16 buffers alive for the call.
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dest_w.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(not(unix), not(windows)))]
fn publish_file_create_new_atomic(_src: &Path, _dest: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic create-only file publication is unsupported on this platform",
    ))
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
fn file_identity_os(path: &Path) -> std::io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path)?;
    Ok(FileId {
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId {
    volume_serial: u64,
    file_id: [u8; 16],
}

#[cfg(windows)]
fn file_identity_os(path: &Path) -> std::io::Result<FileId> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct FileIdInfo {
        volume_serial_number: u64,
        file_id: [u8; 16],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            h_file: *mut std::ffi::c_void,
            file_information_class: i32,
            lp_file_information: *mut std::ffi::c_void,
            dw_buffer_size: u32,
        ) -> i32;
    }

    const FILE_ID_INFO_CLASS: i32 = 18;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    // Open with zero data access (`access_mode(0)`) so querying identity succeeds
    // even when another handle holds locks without FILE_SHARE_DELETE, and do not
    // follow reparse points/symlinks. Use 128-bit `FileIdInfo` (unique on both
    // NTFS and ReFS) and fail closed when a reliable ID cannot be obtained.
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut info = std::mem::MaybeUninit::<FileIdInfo>::zeroed();
    // SAFETY: `file.as_raw_handle()` is a valid open Win32 HANDLE and `info` points
    // to a properly aligned `FileIdInfo` buffer of exact size `size_of::<FileIdInfo>()`.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<FileIdInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `GetFileInformationByHandleEx` returned nonzero and initialized `info`.
    let info = unsafe { info.assume_init() };
    if info.file_id == [0u8; 16] {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "filesystem returned an unreliable all-zero file ID",
        ));
    }
    Ok(FileId {
        volume_serial: info.volume_serial_number,
        file_id: info.file_id,
    })
}

#[cfg(windows)]
fn canonical_dir_entry_name(path: &Path) -> std::io::Result<std::ffi::OsString> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[repr(C)]
    #[allow(dead_code)]
    struct FileTime {
        low_date_time: u32,
        high_date_time: u32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct Win32FindDataW {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        n_file_size_high: u32,
        n_file_size_low: u32,
        dw_reserved0: u32,
        dw_reserved1: u32,
        c_file_name: [u16; 260],
        c_alternate_file_name: [u16; 14],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn FindFirstFileW(
            lp_file_name: *const u16,
            lp_find_file_data: *mut Win32FindDataW,
        ) -> *mut std::ffi::c_void;
        fn FindClose(h_find_file: *mut std::ffi::c_void) -> i32;
    }

    const INVALID_HANDLE_VALUE: *mut std::ffi::c_void = -1isize as *mut std::ffi::c_void;

    // Validate wildcards ONLY in actual path components — never in the Win32
    // verbatim prefix (`\\?\` or `\\?\UNC\...`) produced by `Path::canonicalize()`.
    for comp in path.components() {
        if let std::path::Component::Normal(seg) = comp {
            if seg
                .encode_wide()
                .any(|c| c == u16::from(b'*') || c == u16::from(b'?'))
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "path component contains wildcard characters",
                ));
            }
        }
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut data = std::mem::MaybeUninit::<Win32FindDataW>::zeroed();
    // SAFETY: `wide` is null-terminated UTF-16 and `data` is a valid `Win32FindDataW` buffer.
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), data.as_mut_ptr()) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `handle` is a valid search handle returned by `FindFirstFileW`.
    unsafe {
        FindClose(handle);
    }
    // SAFETY: `FindFirstFileW` succeeded and initialized `data`.
    let data = unsafe { data.assume_init() };
    let nul = data
        .c_file_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(data.c_file_name.len());
    Ok(std::ffi::OsString::from_wide(&data.c_file_name[..nul]))
}

#[cfg(target_os = "linux")]
fn canonical_linux_dir_entry_name(path: &Path) -> Option<std::ffi::OsString> {
    use std::os::unix::io::AsRawFd;
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let fd_path = format!("/proc/self/fd/{}", file.as_raw_fd());
    let resolved = fs::read_link(fd_path).ok()?;
    let resolved_parent = resolved.parent()?;
    let orig_parent = path.parent()?;
    if file_identity(resolved_parent).ok()? != file_identity(orig_parent).ok()? {
        return None;
    }
    resolved.file_name().map(std::ffi::OsStr::to_os_string)
}

#[cfg(unix)]
fn resolve_unix_dir_entry_name(
    parent: &Path,
    entries: &[(std::ffi::OsString, FileId)],
    target_name: &std::ffi::OsStr,
    target_id: FileId,
) -> Option<std::ffi::OsString> {
    let matching: Vec<&std::ffi::OsString> = entries
        .iter()
        .filter(|(_, id)| *id == target_id)
        .map(|(name, _)| name)
        .collect();
    if matching.is_empty() {
        return None;
    }
    if matching.len() == 1 {
        // Only one directory entry in `parent` points to `target_id`; any alternate
        // spelling resolving to `target_id` (e.g. case-insensitive/casefold mount) maps to it.
        return Some(matching[0].clone());
    }
    // Multiple hard-linked entries share `target_id`: match the exact entry name first.
    if let Some(exact) = matching.iter().find(|n| n.as_os_str() == target_name) {
        return Some((*exact).clone());
    }
    // On Linux (e.g. ext4 casefold with NFC/NFD normalization and a hard-linked sibling),
    // ask the kernel dentry cache for the actual on-disk directory entry name instead of
    // guessing with lowercase string equality; fail closed if it cannot be uniquely resolved.
    #[cfg(target_os = "linux")]
    if let Some(actual) = canonical_linux_dir_entry_name(&parent.join(target_name)) {
        if let Some(found) = matching
            .iter()
            .find(|n| n.as_os_str() == actual.as_os_str())
        {
            return Some((*found).clone());
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = parent;
    None
}

#[cfg(all(not(unix), not(windows)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId;

#[cfg(all(not(unix), not(windows)))]
fn file_identity_os(_path: &Path) -> std::io::Result<FileId> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "file identity queries are unsupported on this platform",
    ))
}

fn file_identity(path: &Path) -> std::io::Result<FileId> {
    #[cfg(test)]
    if FAIL_FILE_IDENTITY_PATHS.lock().unwrap().contains_key(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "injected file identity query failure",
        ));
    }
    file_identity_os(path)
}

fn owner_name_matches_pdf(owner: &str, pdf_path: &Path) -> bool {
    let mut comps = Path::new(owner).components();
    if !matches!(
        (comps.next(), comps.next()),
        (Some(std::path::Component::Normal(_)), None)
    ) {
        return false;
    }
    let Some(self_name) = pdf_path.file_name() else {
        return false;
    };
    if std::ffi::OsStr::new(owner) == self_name {
        return true;
    }
    if let Some(parent) = pdf_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let owner_path = parent.join(owner);
        match (file_identity(&owner_path), file_identity(pdf_path)) {
            (Ok(owner_id), Ok(pdf_id)) => {
                if owner_id != pdf_id {
                    return false;
                }
                // Same underlying file object: distinguish a case-insensitive alias of
                // the same directory entry from two distinct hard-linked sibling PDFs.
                #[cfg(windows)]
                {
                    return matches!(
                        (
                            canonical_dir_entry_name(&owner_path),
                            canonical_dir_entry_name(pdf_path)
                        ),
                        (Ok(owner_entry), Ok(pdf_entry)) if owner_entry == pdf_entry
                    );
                }
                #[cfg(unix)]
                {
                    let Ok(entries_iter) = fs::read_dir(parent) else {
                        return false;
                    };
                    let mut dir_entries = Vec::new();
                    for entry_res in entries_iter {
                        let Ok(entry) = entry_res else {
                            return false;
                        };
                        let Ok(ty) = entry.file_type() else {
                            return false;
                        };
                        if !ty.is_file() {
                            continue;
                        }
                        match file_identity(&entry.path()) {
                            Ok(id) => dir_entries.push((entry.file_name(), id)),
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(_) => return false,
                        }
                    }
                    let owner_entry = resolve_unix_dir_entry_name(
                        parent,
                        &dir_entries,
                        std::ffi::OsStr::new(owner),
                        owner_id,
                    );
                    let self_entry =
                        resolve_unix_dir_entry_name(parent, &dir_entries, self_name, pdf_id);
                    return matches!((owner_entry, self_entry), (Some(a), Some(b)) if a == b);
                }
                #[cfg(all(not(unix), not(windows)))]
                {
                    return false;
                }
            }
            // If exactly one path resolves to an existing file, they cannot refer to the same entry.
            (Ok(_), Err(err)) | (Err(err), Ok(_)) if err.kind() == std::io::ErrorKind::NotFound => {
                return false;
            }
            // Fail closed on non-NotFound identity errors rather than falling back to name comparison.
            (Err(err), _) | (_, Err(err)) if err.kind() != std::io::ErrorKind::NotFound => {
                return false;
            }
            _ => {}
        }
    }
    let Some(self_name_str) = self_name.to_str() else {
        return false;
    };
    #[cfg(windows)]
    {
        owner.eq_ignore_ascii_case(self_name_str)
    }
    #[cfg(not(windows))]
    {
        owner == self_name_str
    }
}

/// Returns whether any *other* existing regular `.pdf` directory entry in `pdf_path`'s
/// parent directory derives a primary (`<name>.state.json`) or legacy (`<stem>.state.json`)
/// sidecar path that resolves to the same underlying filesystem file identity as
/// `sidecar_path`. Hard-linked sibling `.pdf` entries are checked as distinct siblings,
/// while alternate spellings of `pdf_path`'s own single directory entry are skipped.
/// Fails closed (`Err`) if the directory cannot be enumerated or if an existing file's
/// identity cannot be determined.
fn sidecar_claimed_by_other_pdf(pdf_path: &Path, sidecar_path: &Path) -> Result<bool> {
    let parent = pdf_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            anyhow!(
                "cannot determine parent directory for {}",
                pdf_path.display()
            )
        })?;
    let self_name = pdf_path
        .file_name()
        .ok_or_else(|| anyhow!("cannot determine filename for {}", pdf_path.display()))?;
    #[cfg(windows)]
    let _ = self_name;
    let target_sc_id = match file_identity(sidecar_path) {
        Ok(id) => id,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(anyhow::Error::new(err).context(format!(
                "failed to determine file identity of sidecar {}",
                sidecar_path.display()
            )));
        }
    };
    let self_id = match file_identity(pdf_path) {
        Ok(id) => Some(id),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(anyhow::Error::new(err).context(format!(
                "failed to determine file identity of sheet {}",
                pdf_path.display()
            )));
        }
    };
    #[cfg(windows)]
    let self_dir_entry_name = if self_id.is_some() {
        match canonical_dir_entry_name(pdf_path) {
            Ok(name) => Some(name),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(anyhow::Error::new(err).context(format!(
                    "failed to determine directory entry name of sheet {}",
                    pdf_path.display()
                )));
            }
        }
    } else {
        None
    };
    let entries = fs::read_dir(parent).with_context(|| {
        format!(
            "failed to inspect directory {} for sidecar ownership",
            parent.display()
        )
    })?;
    let mut pdf_entries: Vec<(std::ffi::OsString, PathBuf, FileId)> = Vec::new();
    for entry_res in entries {
        let entry = entry_res.with_context(|| {
            format!(
                "failed reading directory entry in {} for sidecar ownership",
                parent.display()
            )
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.to_ascii_lowercase().ends_with(".pdf") {
            continue;
        }
        let ty = entry.file_type().with_context(|| {
            format!(
                "failed inspecting directory entry {} for sidecar ownership",
                entry.path().display()
            )
        })?;
        if !ty.is_file() {
            continue;
        }
        let other_path = entry.path();
        let other_id = match file_identity(&other_path) {
            Ok(id) => id,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(anyhow::Error::new(err).context(format!(
                    "failed to determine file identity of sibling sheet {}",
                    other_path.display()
                )));
            }
        };
        pdf_entries.push((name, other_path, other_id));
    }
    #[cfg(unix)]
    let self_dir_entry_name = self_id.and_then(|sid| {
        let name_ids: Vec<(std::ffi::OsString, FileId)> = pdf_entries
            .iter()
            .map(|(n, _, id)| (n.clone(), *id))
            .collect();
        resolve_unix_dir_entry_name(parent, &name_ids, self_name, sid)
    });
    #[cfg(all(not(unix), not(windows)))]
    let self_dir_entry_name: Option<std::ffi::OsString> = self_id.map(|_| self_name.to_os_string());

    for (entry_name, other_path, _other_id) in pdf_entries {
        if self_dir_entry_name.as_deref() == Some(entry_name.as_os_str()) {
            continue;
        }
        for cand in [
            SheetStore::sidecar_path_for(&other_path),
            SheetStore::legacy_sidecar_path_for(&other_path),
        ] {
            match file_identity(&cand) {
                Ok(cand_id) if cand_id == target_sc_id => return Ok(true),
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) if err.kind() == std::io::ErrorKind::InvalidFilename => {
                    match resolve_invalid_filename_sibling_candidate(parent, &cand, err) {
                        Ok(Some(cand_id)) if cand_id == target_sc_id => return Ok(true),
                        Ok(_) => {}
                        Err(err) => {
                            return Err(anyhow::Error::new(err).context(format!(
                                "failed to determine file identity of candidate sidecar {}",
                                cand.display()
                            )));
                        }
                    }
                }
                Err(err) => {
                    return Err(anyhow::Error::new(err).context(format!(
                        "failed to determine file identity of candidate sidecar {}",
                        cand.display()
                    )));
                }
            }
        }
    }
    Ok(false)
}

/// Disambiguates an `ErrorKind::InvalidFilename` failure when querying a derived
/// sibling sidecar candidate (`<other>.pdf.state.json` or `<other>.state.json`).
///
/// Returns:
/// - `Ok(Some(id))` if the candidate actually exists on disk (for example, on
///   Linux when the full path exceeded `PATH_MAX` but a parent-relative lookup
///   succeeded),
/// - `Ok(None)` if the candidate is definitively absent or its basename exceeds
///   the filesystem's filename component limit, or
/// - `Err(err)` (failing closed) when absence cannot be proven.
///
/// Platform distinction:
/// - On Linux, `ENAMETOOLONG` (`InvalidFilename`) can arise from either the
///   filename component exceeding `NAME_MAX` or the full path exceeding
///   `PATH_MAX` (4096 bytes). We open `parent`, verify `/proc/self/fd/<fd>/.`
///   matches `parent`'s `FileId`, and query `/proc/self/fd/<fd>/<basename>`:
///   valid basenames past `PATH_MAX` still resolve to their real `FileId`,
///   while genuinely impossible basenames still return `InvalidFilename`.
/// - On non-Linux Unix, without `/proc/self/fd`, we treat `InvalidFilename` as
///   definitively absent only when the full path is shorter than 1024 bytes
///   (below POSIX/macOS/BSD `PATH_MAX`) and the basename exceeds 255 bytes.
/// - On Windows, `InvalidFilename` covers `ERROR_INVALID_NAME` (123) and
///   `ERROR_FILENAME_EXCED_RANGE` (206); we treat it as absent only when `cand`
///   is verbatim (`\\?\`) or its basename exceeds 255 UTF-16 code units.
fn resolve_invalid_filename_sibling_candidate(
    parent: &Path,
    cand: &Path,
    orig_err: std::io::Error,
) -> std::io::Result<Option<FileId>> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        let Some(cand_name) = cand.file_name() else {
            return Err(orig_err);
        };
        let Ok(parent_id) = file_identity(parent) else {
            return Err(orig_err);
        };
        let Ok(dir_file) = fs::File::open(parent) else {
            return Err(orig_err);
        };
        let fd_dir = PathBuf::from(format!("/proc/self/fd/{}", dir_file.as_raw_fd()));
        if file_identity_os(&fd_dir.join(".")).ok() != Some(parent_id) {
            return Err(orig_err);
        }
        match file_identity_os(&fd_dir.join(cand_name)) {
            Ok(id) => Ok(Some(id)),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidFilename
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::os::unix::ffi::OsStrExt;
        let _ = parent;
        let full_below_path_max = cand.as_os_str().as_bytes().len() < 1024;
        let basename_too_long = cand
            .file_name()
            .is_some_and(|name| name.as_bytes().len() > 255);
        if full_below_path_max && basename_too_long {
            Ok(None)
        } else {
            Err(orig_err)
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let _ = parent;
        let is_verbatim = matches!(
            cand.components().next(),
            Some(std::path::Component::Prefix(p)) if p.kind().is_verbatim()
        );
        let basename_too_long = cand
            .file_name()
            .is_some_and(|name| name.encode_wide().count() > 255);
        if is_verbatim || basename_too_long {
            Ok(None)
        } else {
            Err(orig_err)
        }
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = (parent, cand);
        Err(orig_err)
    }
}

/// Inspects a sidecar file for an explicit `pdfFileName` ownership tag and returns
/// `Some(true)` if it matches `pdf_path`, `Some(false)` if it names another PDF, or
/// `None` if the sidecar is unstamped or unreadable.
fn sidecar_explicit_owner_matches(sidecar_path: &Path, pdf_path: &Path) -> Option<bool> {
    let sm = fs::symlink_metadata(sidecar_path).ok()?;
    if sm.file_type().is_symlink() || !sm.is_file() || sm.len() as usize > MAX_SIDECAR_BYTES {
        return None;
    }
    let parsed = read_bounded(sidecar_path, MAX_SIDECAR_BYTES)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())?;
    let owner = parsed.get("pdfFileName").and_then(Value::as_str)?;
    Some(owner_name_matches_pdf(owner, pdf_path))
}

impl Drop for StagedUpload {
    fn drop(&mut self) {
        drop(self.file.take());
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

fn stage_temp_file(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    // Short fixed-length staging basename independent of destination filename length.
    let tmp = parent.join(format!(
        "{STAGING_PREFIX}{pid}-{nanos}-{seq}{STAGING_SUFFIX}"
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .with_context(|| format!("failed to create staging file {}", tmp.display()))?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("failed writing staging file {}", tmp.display()));
    }
    drop(file);
    Ok(tmp)
}

#[allow(dead_code)]
pub fn write_file_atomic_replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = StagedFile::create(path, bytes)?;
    tmp.publish(path)
        .with_context(|| format!("failed replacing {}", path.display()))?;
    sync_parent_dir(path);
    Ok(())
}

struct TemplateDirIdScan {
    ids: Vec<FileId>,
    /// Set when an existing top-level `templates` directory's file identity could
    /// not be determined. Non-`templates` top-level directories cannot have their
    /// alias status disproved in that case, so listing skips and warns on them
    /// while still returning root-level sheets and explicit `templates/` entries.
    indeterminate: bool,
}

fn collect_pdfs(
    root: &Path,
    dir: &Path,
    template_scan: &TemplateDirIdScan,
    in_template_dir: Option<bool>,
    out: &mut Vec<SheetEntry>,
) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            // Skip non-UTF-8 filenames so lossy replacement characters cannot
            // alias distinct files on disk.
            continue;
        };
        if name_str.starts_with('.') || name_str.contains('\\') || name_str != name_str.trim() {
            continue;
        }
        let path = entry.path();
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            // Resolve template-directory alias state ONCE per top-level directory and
            // reuse the cached classification for every nested directory and PDF under it.
            let child_is_template = match in_template_dir {
                Some(flag) => flag,
                None => {
                    if name_str.eq_ignore_ascii_case("templates") {
                        true
                    } else if template_scan.indeterminate {
                        eprintln!(
                            "WARN: skipping directory {} (template alias status indeterminate)",
                            path.display()
                        );
                        continue;
                    } else if template_scan.ids.is_empty() {
                        false
                    } else {
                        match file_identity(&path) {
                            Ok(id) => template_scan.ids.contains(&id),
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(err) => {
                                eprintln!(
                                    "WARN: skipping directory {} (identity error): {err:#}",
                                    path.display()
                                );
                                continue;
                            }
                        }
                    }
                }
            };
            collect_pdfs(root, &path, template_scan, Some(child_is_template), out)?;
        } else if ty.is_file() && name_str.to_ascii_lowercase().ends_with(".pdf") {
            let is_template = in_template_dir.unwrap_or(false);
            match sheet_entry_from_path_with_template(root, &path, Some(is_template)) {
                Ok(item) => out.push(item),
                Err(err) => {
                    eprintln!("WARN: skipping sheet {}: {err:#}", path.display());
                }
            }
        }
    }
    Ok(())
}

fn collect_stageable_paths(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || name_str.contains('\\') || name_str != name_str.trim() {
            continue;
        }
        let path = entry.path();
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            collect_stageable_paths(root, &path, out)?;
        } else if ty.is_file() && is_sheet_or_sidecar_path(name_str) {
            if let Ok(rel) = path.strip_prefix(root) {
                if let Some(rel_str) = rel.to_str() {
                    out.push(rel_str.replace('\\', "/"));
                }
            }
        }
    }
    Ok(())
}

pub fn is_template_path(rel: &str) -> bool {
    let raw = rel.replace('\\', "/");
    let mut parts = Path::new(&raw).components().filter_map(|c| match c {
        Component::Normal(seg) => seg.to_str(),
        _ => None,
    });
    matches!(parts.next(), Some(first) if first.eq_ignore_ascii_case("templates"))
        && parts.next().is_some()
}

fn collect_template_dir_ids_best_effort(root: &Path) -> Result<TemplateDirIdScan> {
    if !root.exists() {
        return Ok(TemplateDirIdScan {
            ids: Vec::new(),
            indeterminate: false,
        });
    }
    let entries = fs::read_dir(root).with_context(|| {
        format!(
            "failed to inspect store root {} for template directory aliases",
            root.display()
        )
    })?;
    let mut ids = Vec::new();
    let mut indeterminate = false;
    for entry_res in entries {
        let entry = entry_res.with_context(|| {
            format!(
                "failed reading store root entry in {} for template directory aliases",
                root.display()
            )
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.eq_ignore_ascii_case("templates") {
            continue;
        }
        let ty = match entry.file_type() {
            Ok(t) => t,
            Err(err) => {
                eprintln!(
                    "WARN: could not inspect template directory {}: {err:#}",
                    entry.path().display()
                );
                indeterminate = true;
                continue;
            }
        };
        if !ty.is_dir() {
            continue;
        }
        match file_identity(&entry.path()) {
            Ok(tpl_id) => {
                if !ids.contains(&tpl_id) {
                    ids.push(tpl_id);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                eprintln!(
                    "WARN: could not determine file identity of template directory {}: {err:#}",
                    entry.path().display()
                );
                indeterminate = true;
            }
        }
    }
    // Also probe `root/templates` directly so non-ASCII casefold/normalized aliases
    // created before `templates/` (e.g., `templateſ/` on Linux casefold filesystems)
    // still resolve to the templates directory identity.
    let direct_tpl = root.join("templates");
    match fs::symlink_metadata(&direct_tpl) {
        Ok(meta) if meta.file_type().is_dir() => match file_identity(&direct_tpl) {
            Ok(tpl_id) => {
                if !ids.contains(&tpl_id) {
                    ids.push(tpl_id);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                eprintln!(
                    "WARN: could not determine file identity of template directory {}: {err:#}",
                    direct_tpl.display()
                );
                indeterminate = true;
            }
        },
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            eprintln!(
                "WARN: could not inspect template directory {}: {err:#}",
                direct_tpl.display()
            );
            indeterminate = true;
        }
    }
    Ok(TemplateDirIdScan { ids, indeterminate })
}

fn collect_template_dir_ids(root: &Path) -> Result<Vec<FileId>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(root).with_context(|| {
        format!(
            "failed to inspect store root {} for template directory aliases",
            root.display()
        )
    })?;
    let mut ids = Vec::new();
    for entry_res in entries {
        let entry = entry_res.with_context(|| {
            format!(
                "failed reading store root entry in {} for template directory aliases",
                root.display()
            )
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.eq_ignore_ascii_case("templates") {
            continue;
        }
        let ty = entry.file_type().with_context(|| {
            format!(
                "failed inspecting store root entry {} for template directory aliases",
                entry.path().display()
            )
        })?;
        if !ty.is_dir() {
            continue;
        }
        match file_identity(&entry.path()) {
            Ok(tpl_id) => {
                if !ids.contains(&tpl_id) {
                    ids.push(tpl_id);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(anyhow::Error::new(err).context(format!(
                    "failed to determine directory identity for {}",
                    entry.path().display()
                )));
            }
        }
    }
    let direct_tpl = root.join("templates");
    match fs::symlink_metadata(&direct_tpl) {
        Ok(meta) if meta.file_type().is_dir() => match file_identity(&direct_tpl) {
            Ok(tpl_id) => {
                if !ids.contains(&tpl_id) {
                    ids.push(tpl_id);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(anyhow::Error::new(err).context(format!(
                    "failed to determine directory identity for {}",
                    direct_tpl.display()
                )));
            }
        },
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(anyhow::Error::new(err).context(format!(
                "failed inspecting template directory {} for template directory aliases",
                direct_tpl.display()
            )));
        }
    }
    Ok(ids)
}

fn is_path_in_templates_dir(root: &Path, normalized: &str) -> Result<bool> {
    if is_template_path(normalized) {
        return Ok(true);
    }
    let mut parts = normalized.split('/').filter(|s| !s.is_empty());
    let Some(first) = parts.next() else {
        return Ok(false);
    };
    if parts.next().is_none() {
        return Ok(false);
    }
    let top_path = root.join(first);
    let top_id = match file_identity(&top_path) {
        Ok(id) => id,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(anyhow::Error::new(err).context(format!(
                "failed to determine directory identity for {}",
                top_path.display()
            )));
        }
    };
    let template_dir_ids = collect_template_dir_ids(root)?;
    Ok(template_dir_ids.contains(&top_id))
}

pub fn normalize_new_character_path(name: &str) -> Result<String> {
    let trimmed = name.trim().replace('\\', "/");
    if trimmed.is_empty() {
        bail!("character name cannot be empty");
    }
    let with_ext = if trimmed.to_ascii_lowercase().ends_with(".pdf") {
        trimmed
    } else {
        format!("{trimmed}.pdf")
    };
    let parts = validate_safe_rel_pdf_path(&with_ext)?;
    let normalized = parts.join("/");
    reject_reserved_sidecar_parent_path(&normalized)?;
    if is_template_path(&normalized) {
        bail!("character path cannot be inside templates/");
    }
    Ok(normalized)
}

fn reject_reserved_sidecar_parent_path(normalized: &str) -> Result<()> {
    let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() > 1 {
        for dir_seg in &parts[..parts.len() - 1] {
            if ends_with_reserved_sidecar_suffix(dir_seg) {
                bail!("sheet path directory cannot use reserved .state.json suffix");
            }
        }
    }
    Ok(())
}

fn is_unicode_default_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

fn ends_with_reserved_sidecar_suffix(seg: &str) -> bool {
    let mut folded = String::with_capacity(seg.len());
    for ch in seg.chars() {
        if is_unicode_default_ignorable(ch) {
            continue;
        }
        match ch {
            '\u{017f}' => folded.push('s'),
            '\u{fb05}' | '\u{fb06}' => folded.push_str("st"),
            c => folded.push(c.to_ascii_lowercase()),
        }
    }
    folded.ends_with(".state.json")
}

fn validate_safe_rel_pdf_path(rel: &str) -> Result<Vec<String>> {
    if rel.is_empty() || rel.len() > 240 {
        bail!("invalid sheet path");
    }
    if rel.bytes().any(|b| b < 0x20 || b == 0x7f) {
        bail!("sheet path contains control characters");
    }
    let path = Path::new(rel);
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| anyhow!("sheet path must be valid UTF-8"))?;
                if s.is_empty() || s.starts_with('.') || s == ".git" {
                    bail!("sheet path cannot contain hidden or .git segments");
                }
                if s != s.trim() {
                    bail!("sheet path segments cannot have leading or trailing whitespace");
                }
                parts.push(s.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("sheet path must stay inside the sheet store");
            }
        }
    }
    if parts.is_empty() {
        bail!("sheet path is empty");
    }
    let normalized = parts.join("/");
    if !normalized.to_ascii_lowercase().ends_with(".pdf") {
        bail!("sheet path must end with .pdf");
    }
    Ok(parts)
}

fn sheet_entry_from_path(root: &Path, abs: &Path) -> Result<SheetEntry> {
    sheet_entry_from_path_with_template(root, abs, None)
}

fn sheet_entry_from_path_with_template(
    root: &Path,
    abs: &Path,
    is_template_override: Option<bool>,
) -> Result<SheetEntry> {
    let rel_path = abs.strip_prefix(root).unwrap_or(abs);
    let rel = rel_path
        .to_str()
        .ok_or_else(|| anyhow!("sheet path must be valid UTF-8"))?
        .replace('\\', "/");
    // Enforce the exact same identifier validation as `resolve_safe_pdf_path`
    // (UTF-8, <=240 bytes, no control chars, no hidden/whitespace-padded segments)
    // so every discovered sheet identifier is guaranteed to reopen cleanly.
    let parts = validate_safe_rel_pdf_path(&rel)?;
    let rel = parts.join("/");
    let name = abs
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| rel.clone());
    let meta = fs::symlink_metadata(abs)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        bail!("not a regular file");
    }
    if meta.len() as usize > MAX_PDF_BYTES {
        bail!("sheet exceeds 64 MiB limit");
    }
    let pdf_sha = sha256_file_bounded(abs, MAX_PDF_BYTES)?;
    let pdf_modified = meta.modified().ok();
    let modified_unix = pdf_modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let primary_sidecar = SheetStore::sidecar_path_for(abs);
    let legacy_sidecar = SheetStore::legacy_sidecar_path_for(abs);
    // Evaluate primary first, then fall back to legacy if the primary candidate is
    // absent, invalid, stale, or owned by another sheet (e.g. `Hero.pdf.pdf.state.json`
    // belonging to `Hero.pdf.pdf.pdf` while `Hero.pdf.state.json` belongs to `Hero.pdf.pdf`).
    let sidecar_json = [(primary_sidecar, false), (legacy_sidecar, true)]
        .into_iter()
        .find_map(|(p, is_legacy)| {
            let sm = fs::symlink_metadata(&p).ok()?;
            if sm.file_type().is_symlink() || !sm.is_file() || sm.len() as usize > MAX_SIDECAR_BYTES
            {
                return None;
            }
            let parsed = read_bounded(&p, MAX_SIDECAR_BYTES)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())?;
            // Enforce sidecar ownership: if `pdfFileName` is stamped, it must match this PDF;
            // if unstamped, reject ambiguous sidecars that another existing PDF in the same
            // directory also derives as its primary or legacy sidecar (e.g. `Hero.pdf` vs
            // `Hero.pdf.pdf`, or case-variant siblings sharing `Hero.state.json`).
            match parsed.get("pdfFileName").and_then(Value::as_str) {
                Some(owner) => {
                    if !owner_name_matches_pdf(owner, abs) {
                        return None;
                    }
                }
                None => {
                    // Fail closed if directory enumeration fails so unverified unstamped
                    // sidecars are never misattributed.
                    if sidecar_claimed_by_other_pdf(abs, &p).unwrap_or(true) {
                        return None;
                    }
                }
            }
            // Use sidecar metadata only when its recorded PDF SHA-256 matches the
            // current PDF bytes. Legacy pre-hash sidecars (without `pdfSha256` and
            // without the v1 schema tag) are accepted only if they are at least as
            // recent as the PDF file.
            match parsed.get("pdfSha256").and_then(Value::as_str) {
                Some(recorded) if recorded.eq_ignore_ascii_case(&pdf_sha) => Some(parsed),
                Some(_) => None,
                None => {
                    let has_v1_schema = parsed.get("schema").is_some();
                    let sidecar_fresh = match (sm.modified().ok(), pdf_modified) {
                        (Some(sc_t), Some(pdf_t)) => sc_t >= pdf_t,
                        _ => false,
                    };
                    if is_legacy && !has_v1_schema && sidecar_fresh {
                        Some(parsed)
                    } else {
                        None
                    }
                }
            }
        });
    let str_opt = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let is_template = match is_template_override {
        Some(flag) => flag,
        None => is_path_in_templates_dir(root, &rel)?,
    };
    Ok(SheetEntry {
        path: rel,
        name,
        size_bytes: meta.len(),
        sha256: pdf_sha,
        modified_unix,
        is_template,
        has_state_sidecar: sidecar_json.is_some(),
        character_name: sidecar_json
            .as_ref()
            .and_then(|j| str_opt(&j["character"]["name"])),
        class_and_levels: sidecar_json
            .as_ref()
            .and_then(|j| str_opt(&j["character"]["classAndLevels"])),
        level: sidecar_json
            .as_ref()
            .and_then(|j| str_opt(&j["character"]["level"])),
    })
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn hostname_slug() -> String {
    let raw = std::env::var("HOSTNAME")
        .or_else(|_| fs::read_to_string("/etc/hostname"))
        .unwrap_or_else(|_| "mpmb".into());
    let slug: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(24)
        .collect();
    if slug.is_empty() {
        "mpmb".into()
    } else {
        slug
    }
}

fn redact_url(url: &str) -> String {
    if let Some(scheme_end) = url.find("://") {
        let rest = &url[scheme_end + 3..];
        let authority_end = rest.find('/').unwrap_or(rest.len());
        if let Some(at) = rest[..authority_end].find('@') {
            return format!("{}***@{}", &url[..scheme_end + 3], &rest[at + 1..]);
        }
    }
    url.to_owned()
}

fn redact_secrets(text: &str, token: Option<&str>) -> String {
    let mut out = text.to_owned();
    if let Some(tok) = token.filter(|t| !t.is_empty()) {
        out = out.replace(tok, "***");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "mpmb-storage-{label}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_git_cmd(cwd: Option<&Path>) -> Command {
        let mut cmd = Command::new("git");
        for key in GIT_ENV_SCRUB_KEYS {
            cmd.env_remove(key);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd
    }

    fn init_bare_remote(path: &Path) {
        let status = test_git_cmd(None)
            .args(["init", "--bare", "-b", "main"])
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success(), "git init --bare failed");
    }

    fn valid_test_pdf(tag: &str) -> Vec<u8> {
        use lopdf::{dictionary, Object, StringFormat};
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let field_id = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::String(b"PC Name".to_vec(), StringFormat::Literal),
            "V" => Object::String(tag.as_bytes().to_vec(), StringFormat::Literal),
            "Rect" => vec![10.into(), 10.into(), 200.into(), 40.into()],
        });
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Annots" => vec![field_id.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let form_id = doc.add_object(dictionary! {
            "Fields" => vec![field_id.into()],
        });
        let cat_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "AcroForm" => form_id,
        });
        doc.trailer.set("Root", cat_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn safe_path_validation_rejects_traversal_hidden_and_non_pdf() {
        let root = temp_dir("safe-paths");
        let store = SheetStore::open(StoreConfig {
            root: root.clone(),
            git: None,
        })
        .unwrap();

        for bad in [
            "",
            "../escape.pdf",
            "/etc/passwd.pdf",
            ".git/config.pdf",
            "sub/.hidden.pdf",
            "notes.txt",
            "bad\0name.pdf",
        ] {
            assert!(
                store.resolve_safe_pdf_path(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }

        let (norm, abs) = store.resolve_safe_pdf_path("campaign/hero.pdf").unwrap();
        assert_eq!(norm, "campaign/hero.pdf");
        assert!(abs.starts_with(store.root()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn atomic_save_enforces_external_modification_conflict_guard_and_writes_sidecar() {
        let root = temp_dir("conflict-guard");
        let store = SheetStore::open(StoreConfig {
            root: root.clone(),
            git: None,
        })
        .unwrap();

        let v1_buf = valid_test_pdf("v1");
        let v1 = v1_buf.as_slice();
        let uploaded = store.upload_sheet("hero.pdf", v1, false).unwrap();
        assert_eq!(uploaded.sha256, sha256_hex(v1));
        assert!(store.upload_sheet("hero.pdf", v1, false).is_err());

        // Matching expected SHA succeeds and writes the human-readable sidecar.
        let v2 = b"%PDF-1.7\n%v2\n";
        let sidecar = json!({
            "character": {"name": "Aelar", "classAndLevels": "Wizard 5", "level": "5"},
            "hp": {"current": "32", "max": "32"}
        });
        let saved = store
            .save_sheet_atomic(
                "hero.pdf",
                v2,
                Some(&uploaded.sha256),
                Some(&sidecar),
                false,
            )
            .unwrap();
        let v2_sha = match saved {
            SaveResult::Saved {
                sha256,
                sidecar_written,
                ..
            } => {
                assert!(sidecar_written);
                sha256
            }
            other => panic!("expected Saved, got {other:?}"),
        };

        // List reads character metadata from the sidecar cleanly.
        let listed = store.list_sheets().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].has_state_sidecar);
        assert_eq!(listed[0].character_name.as_deref(), Some("Aelar"));
        assert_eq!(listed[0].level.as_deref(), Some("5"));

        // Stale SHA triggers Conflict without overwriting v2.
        let v3 = b"%PDF-1.7\n%v3-stale\n";
        let conflict = store
            .save_sheet_atomic("hero.pdf", v3, Some(&uploaded.sha256), None, false)
            .unwrap();
        assert_eq!(
            conflict,
            SaveResult::Conflict {
                expected_sha256: uploaded.sha256,
                current_sha256: v2_sha.clone(),
            }
        );
        let (_, _, disk_bytes, disk_sha) = store.read_sheet_bytes("hero.pdf").unwrap();
        assert_eq!(disk_bytes, v2);
        assert_eq!(disk_sha, v2_sha);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn git_store_pushes_pulls_and_preserves_diverged_edits_on_conflict_branch() {
        let base = temp_dir("git-e2e");
        let bare = base.join("remote.git");
        let work_a = base.join("client-a");
        let work_b = base.join("client-b");
        init_bare_remote(&bare);
        let url = bare.to_string_lossy().into_owned();

        // Client A initializes against the empty bare remote and pushes first sheet + sidecar.
        let store_a = SheetStore::open(StoreConfig {
            root: work_a.clone(),
            git: Some(GitConfig::new(url.clone())),
        })
        .unwrap();
        let v1 = valid_test_pdf("initial");
        store_a
            .upload_sheet("campaign/hero.pdf", &v1, false)
            .unwrap();
        store_a
            .save_sheet_atomic(
                "campaign/hero.pdf",
                &v1,
                None,
                Some(&json!({"character":{"name":"Lyra","level":"3"}})),
                true,
            )
            .unwrap();
        let sync1 = store_a.git_sync("Initial Lyra level 3").unwrap();
        assert_eq!(sync1.status, "synced");
        assert!(sync1.committed);
        assert!(sync1.pushed);
        assert!(sync1.conflict_branch.is_none());

        // Client B clones the bare remote and sees Lyra immediately.
        let store_b = SheetStore::open(StoreConfig {
            root: work_b.clone(),
            git: Some(GitConfig::new(url)),
        })
        .unwrap();
        let sheets_b = store_b.list_sheets().unwrap();
        assert_eq!(sheets_b.len(), 1);
        assert_eq!(sheets_b[0].path, "campaign/hero.pdf");
        assert_eq!(sheets_b[0].character_name.as_deref(), Some("Lyra"));

        // Client A advances to level 4 and pushes to main.
        let v2_a = b"%PDF-1.7\n%level4-from-desktop\n";
        store_a
            .save_sheet_atomic(
                "campaign/hero.pdf",
                v2_a,
                None,
                Some(&json!({"character":{"name":"Lyra","level":"4"}})),
                true,
            )
            .unwrap();
        let sync_a2 = store_a.git_sync("Desktop level 4").unwrap();
        assert_eq!(sync_a2.status, "synced");

        // Meanwhile Client B edits without pulling first — push to main is rejected,
        // so store_b MUST preserve Client B's commit on a remote conflict/* branch!
        let v2_b = b"%PDF-1.7\n%session-hp-from-phone\n";
        store_b
            .save_sheet_atomic(
                "campaign/hero.pdf",
                v2_b,
                None,
                Some(&json!({"character":{"name":"Lyra","level":"3","hp":"18"}})),
                true,
            )
            .unwrap();
        let sync_b = store_b.git_sync("Phone HP update").unwrap();
        assert_eq!(sync_b.status, "conflict_branch");
        assert!(sync_b.committed);
        assert!(sync_b.pushed);
        let conflict_branch = sync_b
            .conflict_branch
            .expect("conflict branch should be created on divergence");
        assert!(conflict_branch.starts_with("conflict/"));

        // Independently verify the bare remote actually contains BOTH main and the conflict branch.
        let refs_out = test_git_cmd(Some(&bare))
            .args(["for-each-ref", "--format=%(refname:short)"])
            .output()
            .unwrap();
        let refs_str = String::from_utf8_lossy(&refs_out.stdout);
        assert!(refs_str.lines().any(|l| l == "main"));
        assert!(refs_str.lines().any(|l| l == conflict_branch));

        // Verify history listing works on client A.
        let history = store_a.git_history(Some("campaign/hero.pdf"), 10).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].subject, "Desktop level 4");
        assert_eq!(history[1].subject, "Initial Lyra level 3");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn external_deletion_triggers_conflict_until_forced() {
        let root = temp_dir("deleted-conflict");
        let store = SheetStore::open(StoreConfig {
            root: root.clone(),
            git: None,
        })
        .unwrap();
        let v1 = valid_test_pdf("del-v1");
        let up = store.upload_sheet("hero.pdf", &v1, false).unwrap();

        // Simulate external deletion (e.g. deleted on desktop before phone saves).
        fs::remove_file(store.root().join("hero.pdf")).unwrap();

        let conflict = store
            .save_sheet_atomic(
                "hero.pdf",
                b"%PDF-1.7\n%v2\n",
                Some(&up.sha256),
                None,
                false,
            )
            .unwrap();
        assert_eq!(
            conflict,
            SaveResult::Conflict {
                expected_sha256: up.sha256.clone(),
                current_sha256: "<deleted>".into(),
            }
        );
        assert!(!store.root().join("hero.pdf").exists());

        // Explicit force=true recreates the sheet cleanly.
        let forced = store
            .save_sheet_atomic("hero.pdf", b"%PDF-1.7\n%v2\n", Some(&up.sha256), None, true)
            .unwrap();
        assert!(matches!(forced, SaveResult::Saved { .. }));
        assert!(store.root().join("hero.pdf").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn special_mpmb_and_unicode_filenames_roundtrip_through_git_and_sidecar() {
        let base = temp_dir("special-names");
        let bare = base.join("remote.git");
        let work = base.join("work");
        init_bare_remote(&bare);
        let store = SheetStore::open(StoreConfig {
            root: work.clone(),
            git: Some(GitConfig::new(bare.to_string_lossy().into_owned())),
        })
        .unwrap();

        let tricky = "Campaign 2024/Élodie's Sheet (v24.2.0+261023) [Printer Friendly].pdf";
        let bytes = valid_test_pdf("unicode-special");
        store.upload_sheet(tricky, &bytes, false).unwrap();
        store
            .save_sheet_atomic(
                tricky,
                &bytes,
                None,
                Some(&json!({"character":{"name":"Élodie","level":"7"}})),
                true,
            )
            .unwrap();
        let sync = store.git_sync("Add Élodie's 2024 sheet").unwrap();
        assert_eq!(sync.status, "synced");

        let listed = store.list_sheets().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, tricky);
        assert_eq!(listed[0].character_name.as_deref(), Some("Élodie"));

        let history = store.git_history(Some(tricky), 5).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].subject, "Add Élodie's 2024 sheet");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rapid_back_to_back_diverged_pushes_create_distinct_conflict_branches() {
        let base = temp_dir("rapid-conflicts");
        let bare = base.join("remote.git");
        let work_a = base.join("a");
        let work_b = base.join("b");
        init_bare_remote(&bare);
        let url = bare.to_string_lossy().into_owned();

        let store_a = SheetStore::open(StoreConfig {
            root: work_a,
            git: Some(GitConfig::new(url.clone())),
        })
        .unwrap();
        store_a
            .upload_sheet("s.pdf", &valid_test_pdf("0"), false)
            .unwrap();
        store_a.git_sync("base").unwrap();

        let store_b = SheetStore::open(StoreConfig {
            root: work_b,
            git: Some(GitConfig::new(url)),
        })
        .unwrap();

        // Advance remote main via A.
        store_a
            .save_sheet_atomic("s.pdf", b"%PDF-1.7\n%a1\n", None, None, true)
            .unwrap();
        store_a.git_sync("a1").unwrap();

        // Two rapid diverged pushes from B within the same second must BOTH succeed
        // on distinct remote conflict branches without colliding.
        store_b
            .save_sheet_atomic("s.pdf", b"%PDF-1.7\n%b1\n", None, None, true)
            .unwrap();
        let c1 = store_b.git_sync("b1").unwrap();
        store_b
            .save_sheet_atomic("s.pdf", b"%PDF-1.7\n%b2\n", None, None, true)
            .unwrap();
        let c2 = store_b.git_sync("b2").unwrap();

        assert_eq!(c1.status, "conflict_branch");
        assert_eq!(c2.status, "conflict_branch");
        let b1 = c1.conflict_branch.unwrap();
        let b2 = c2.conflict_branch.unwrap();
        assert_ne!(b1, b2, "rapid conflict branches must be unique");

        let b1_pdf = test_git_cmd(Some(&bare))
            .args(["show", &format!("{b1}:s.pdf")])
            .output()
            .unwrap();
        let b2_pdf = test_git_cmd(Some(&bare))
            .args(["show", &format!("{b2}:s.pdf")])
            .output()
            .unwrap();
        assert_eq!(b1_pdf.stdout, b"%PDF-1.7\n%b1\n");
        assert_eq!(b2_pdf.stdout, b"%PDF-1.7\n%b2\n");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn git_pull_refuses_dirty_tree_and_diverged_history_without_losing_edits() {
        let base = temp_dir("pull-guards");
        let bare = base.join("remote.git");
        let work_a = base.join("a");
        let work_b = base.join("b");
        init_bare_remote(&bare);
        let url = bare.to_string_lossy().into_owned();

        let store_a = SheetStore::open(StoreConfig {
            root: work_a,
            git: Some(GitConfig::new(url.clone())),
        })
        .unwrap();
        store_a
            .upload_sheet("s.pdf", &valid_test_pdf("v0"), false)
            .unwrap();
        store_a.git_sync("v0").unwrap();

        let store_b = SheetStore::open(StoreConfig {
            root: work_b,
            git: Some(GitConfig::new(url)),
        })
        .unwrap();

        // Advance remote via A.
        store_a
            .save_sheet_atomic("s.pdf", b"%PDF-1.7\n%remote-v1\n", None, None, true)
            .unwrap();
        store_a.git_sync("remote-v1").unwrap();

        // Dirty local edit on B: pull must refuse with dirty=true and preserve local bytes.
        store_b
            .save_sheet_atomic("s.pdf", b"%PDF-1.7\n%local-dirty\n", None, None, true)
            .unwrap();
        let pull_dirty = store_b.git_pull().unwrap();
        assert!(pull_dirty.dirty);
        assert!(!pull_dirty.updated);
        assert_eq!(
            store_b.read_sheet_bytes("s.pdf").unwrap().2,
            b"%PDF-1.7\n%local-dirty\n"
        );

        // Commit locally on B (diverged from remote): ff-only pull must fail cleanly
        // without corrupting or discarding B's local commit.
        let _ = store_b.git_sync("local-commit").unwrap();
        assert!(store_b.git_pull().is_err());
        assert_eq!(
            store_b.read_sheet_bytes("s.pdf").unwrap().2,
            b"%PDF-1.7\n%local-dirty\n"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn upload_rejects_empty_and_non_pdf_payloads() {
        let root = temp_dir("upload-validation");
        let store = SheetStore::open(StoreConfig {
            root: root.clone(),
            git: None,
        })
        .unwrap();
        assert!(store.upload_sheet("empty.pdf", b"", false).is_err());
        assert!(store.upload_sheet("fake.pdf", b"not a pdf", false).is_err());
        assert!(store.list_sheets().unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_multithreaded_store_operations_never_corrupt_files_or_collide() {
        use std::sync::{Arc, Barrier};

        let base = temp_dir("mt-store");
        let bare = base.join("remote.git");
        let work = base.join("work");
        init_bare_remote(&bare);
        let store = Arc::new(
            SheetStore::open(StoreConfig {
                root: work,
                git: Some(GitConfig::new(bare.to_string_lossy().into_owned())),
            })
            .unwrap(),
        );
        store
            .upload_sheet("shared.pdf", &valid_test_pdf("init"), false)
            .unwrap();

        let threads = 8;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for tid in 0..threads {
            let st = Arc::clone(&store);
            let bar = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                bar.wait();
                for iter in 0..10 {
                    let payload = format!("%PDF-1.7\n%thread-{tid}-iter-{iter}\n");
                    let sidecar = json!({"character":{"name":format!("Hero-{tid}-{iter}")}});
                    // Mix forced writes, CAS conflict-checked writes, reads, listings, and syncs.
                    if iter % 3 == 0 {
                        let res = st
                            .save_sheet_atomic(
                                "shared.pdf",
                                payload.as_bytes(),
                                Some("intentionally-stale-sha"),
                                Some(&sidecar),
                                false,
                            )
                            .unwrap();
                        assert!(matches!(res, SaveResult::Conflict { .. }));
                    } else {
                        let res = st
                            .save_sheet_atomic(
                                "shared.pdf",
                                payload.as_bytes(),
                                None,
                                Some(&sidecar),
                                true,
                            )
                            .unwrap();
                        assert!(matches!(res, SaveResult::Saved { .. }));
                    }
                    let (_, _, bytes, _) = st.read_sheet_bytes("shared.pdf").unwrap();
                    assert!(bytes.starts_with(b"%PDF-1.7\n"));
                    let listed = st.list_sheets().unwrap();
                    assert_eq!(listed.len(), 1);
                }
                if tid % 2 == 0 {
                    let sync = st.git_sync(&format!("sync from thread {tid}")).unwrap();
                    assert!(sync.pushed || sync.status == "clean");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        // Final sync must succeed cleanly with zero leftover .mpmb-tmp-* staging files.
        let final_sync = store.git_sync("final").unwrap();
        assert!(final_sync.pushed);
        for entry in fs::read_dir(store.root()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                !name.contains(".mpmb-tmp-"),
                "stray staging file leaked: {name}"
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn storage_hardening_symlinks_sidecars_pushurl_branch_and_ignored_files() {
        let base = temp_dir("storage-hardening");
        let outside = base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("leak.pdf"), b"%PDF-1.7\n%secret\n").unwrap();

        let bare = base.join("remote.git");
        let bare2 = base.join("remote2.git");
        init_bare_remote(&bare);
        init_bare_remote(&bare2);
        let work = base.join("work");

        let store = SheetStore::open(StoreConfig {
            root: work.clone(),
            git: Some(GitConfig::new(bare.to_string_lossy().into_owned())),
        })
        .unwrap();

        // 1. Symlink escape is rejected on read/upload/save.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, work.join("linked")).unwrap();
            assert!(store.read_sheet_bytes("linked/leak.pdf").is_err());
            assert!(store
                .upload_sheet("linked/new.pdf", &valid_test_pdf("x"), true)
                .is_err());
        }

        // 2. Sidecar directory error leaves PDF untouched.
        let orig = valid_test_pdf("orig");
        let uploaded = store.upload_sheet("hero.pdf", &orig, false).unwrap();
        let sc = SheetStore::sidecar_path_for(&work.join("hero.pdf"));
        fs::create_dir_all(&sc).unwrap();
        let err = store.save_sheet_atomic(
            "hero.pdf",
            b"%PDF-1.7\n%updated\n",
            Some(&uploaded.sha256),
            Some(&json!({"character": {"name": "Hero"}})),
            false,
        );
        assert!(err.is_err());
        assert_eq!(store.read_sheet_bytes("hero.pdf").unwrap().2, orig);
        fs::remove_dir(&sc).unwrap();

        // 3. Overwrite upload invalidates stale sidecar metadata.
        let saved = store
            .save_sheet_atomic(
                "hero.pdf",
                b"%PDF-1.7\n%v2\n",
                Some(&uploaded.sha256),
                Some(&json!({"character": {"name": "OldHero"}})),
                false,
            )
            .unwrap();
        assert!(matches!(
            saved,
            SaveResult::Saved {
                sidecar_written: true,
                ..
            }
        ));
        let replaced = store
            .upload_sheet("hero.pdf", &valid_test_pdf("v3"), true)
            .unwrap();
        assert!(!replaced.has_state_sidecar);
        assert_eq!(replaced.character_name, None);

        // 4. Ignored PDF does not block syncing other sheets, and unrelated tracked files stay unstaged.
        fs::write(work.join(".gitignore"), "drafts/\n").unwrap();
        store
            .upload_sheet("drafts/local-only.pdf", &valid_test_pdf("draft"), false)
            .unwrap();
        #[cfg(unix)]
        store
            .upload_sheet(":colon.pdf", &valid_test_pdf("colon"), false)
            .unwrap();
        fs::write(work.join("README.md"), "unrelated\n").unwrap();
        let sync = store.git_sync("sync sheets only").unwrap();
        assert!(sync.committed && sync.pushed);
        #[cfg(unix)]
        {
            let history = store.git_history(Some(":colon.pdf"), 5).unwrap();
            assert_eq!(history.len(), 1);
        }
        let committed_files = String::from_utf8(
            test_git_cmd(Some(&bare))
                .args(["show", "--name-only", "--format=", "main"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(committed_files.contains("hero.pdf"));
        #[cfg(unix)]
        assert!(committed_files.contains(":colon.pdf"));
        assert!(!committed_files.contains("drafts/local-only.pdf"));
        assert!(!committed_files.contains("README.md"));

        // 5. Explicit mismatched pushurl fails closed on re-open.
        let status = test_git_cmd(Some(&work))
            .args([
                "remote",
                "set-url",
                "--push",
                "origin",
                &bare2.to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
        let err = SheetStore::open(StoreConfig {
            root: work.clone(),
            git: Some(GitConfig::new(bare.to_string_lossy().into_owned())),
        });
        assert!(err.is_err());

        // Clear explicit pushurl and test wrong active branch rejection.
        let _ = test_git_cmd(Some(&work))
            .args(["config", "--unset", "remote.origin.pushurl"])
            .status();
        let status = test_git_cmd(Some(&work))
            .args(["checkout", "-b", "other-branch"])
            .status()
            .unwrap();
        assert!(status.success());
        let err = SheetStore::open(StoreConfig {
            root: work.clone(),
            git: Some(GitConfig::new(bare.to_string_lossy().into_owned())),
        });
        assert!(err.is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn storage_round2_hardening_paths_locks_sidecars_fetch_head_and_renames() {
        let base = temp_dir("storage-round2");
        let bare = base.join("remote.git");
        let work_a = base.join("a");
        let work_b = base.join("b");
        init_bare_remote(&bare);
        let url = bare.to_string_lossy().into_owned();

        let store_a = SheetStore::open(StoreConfig {
            root: work_a.clone(),
            git: Some(GitConfig::new(url.clone())),
        })
        .unwrap();

        // 1. Whitespace-padded sheet paths are rejected so returned paths always reopen the same file.
        for bad in ["./ hero.pdf", " hero.pdf", "sub/ hero.pdf", "hero.pdf "] {
            assert!(
                store_a.resolve_safe_pdf_path(bad).is_err(),
                "expected whitespace path rejection for {bad:?}"
            );
        }
        // Discovery also skips any leading-space PDF checked into the directory.
        fs::write(work_a.join(" stray.pdf"), b"%PDF-1.7\n%stray\n").unwrap();
        assert!(store_a.list_sheets().unwrap().is_empty());
        fs::remove_file(work_a.join(" stray.pdf")).unwrap();

        // 2. Oversized serialized PDF is rejected before staging, leaving existing PDF untouched.
        let v1 = valid_test_pdf("r2-v1");
        let up = store_a.upload_sheet("hero.pdf", &v1, false).unwrap();
        let oversized = vec![b'x'; MAX_PDF_BYTES + 1];
        assert!(store_a
            .save_sheet_atomic(
                "hero.pdf",
                &oversized,
                Some(&up.sha256),
                Some(&json!({"character": {"name": "TooBig"}})),
                false,
            )
            .is_err());
        assert_eq!(store_a.read_sheet_bytes("hero.pdf").unwrap().2, v1);

        // 3. Stale sidecar metadata (mismatched pdfSha256) is ignored by listing.
        let saved = store_a
            .save_sheet_atomic(
                "hero.pdf",
                b"%PDF-1.7\n%v2\n",
                Some(&up.sha256),
                Some(&json!({"character": {"name": "V2Name"}})),
                false,
            )
            .unwrap();
        assert!(matches!(saved, SaveResult::Saved { .. }));
        assert_eq!(
            store_a.list_sheets().unwrap()[0].character_name.as_deref(),
            Some("V2Name")
        );
        // Externally replace PDF without touching sidecar.
        fs::write(work_a.join("hero.pdf"), b"%PDF-1.7\n%external-v3\n").unwrap();
        let listed = store_a.list_sheets().unwrap();
        assert_eq!(listed[0].character_name, None);
        assert!(!listed[0].has_state_sidecar);

        // 4. Deleted PDF reports Conflict even when the sidecar path is a directory.
        let v4 = valid_test_pdf("r2-v4");
        let up4 = store_a.upload_sheet("del.pdf", &v4, false).unwrap();
        fs::remove_file(work_a.join("del.pdf")).unwrap();
        let del_sc = SheetStore::sidecar_path_for(&work_a.join("del.pdf"));
        fs::create_dir_all(&del_sc).unwrap();
        let conflict = store_a
            .save_sheet_atomic(
                "del.pdf",
                b"%PDF-1.7\n%v5\n",
                Some(&up4.sha256),
                Some(&json!({"character": {"name": "Ghost"}})),
                false,
            )
            .unwrap();
        assert_eq!(
            conflict,
            SaveResult::Conflict {
                expected_sha256: up4.sha256,
                current_sha256: "<deleted>".into(),
            }
        );
        fs::remove_dir(&del_sc).unwrap();

        // 5. Unacquirable store lock (.mpmb-store.lock as a directory) fails closed on save & overwrite.
        let lock_path = work_a.join(".mpmb-store.lock");
        let _ = fs::remove_file(&lock_path);
        fs::create_dir_all(&lock_path).unwrap();
        assert!(store_a
            .save_sheet_atomic("hero.pdf", b"%PDF-1.7\n%blocked\n", None, None, true)
            .is_err());
        assert!(store_a
            .upload_sheet("hero.pdf", &valid_test_pdf("blocked-up"), true)
            .is_err());
        fs::remove_dir(&lock_path).unwrap();

        // 6. Literal pathspec-magic filename `:(glob)hero.pdf` syncs cleanly on Unix.
        #[cfg(unix)]
        {
            store_a
                .upload_sheet(":(glob)hero.pdf", &valid_test_pdf("glob"), false)
                .unwrap();
        }
        let sync1 = store_a.git_sync("Initial with literal pathspec").unwrap();
        assert!(sync1.pushed);

        // 7. Staged rename from unrelated file (`notes.txt` -> `renamed.pdf`) is rejected.
        fs::write(work_a.join("notes.txt"), "%PDF-1.7\n%notes\n").unwrap();
        assert!(test_git_cmd(Some(&work_a))
            .args(["add", "notes.txt"])
            .status()
            .unwrap()
            .success());
        assert!(test_git_cmd(Some(&work_a))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@local",
                "commit",
                "-m",
                "track notes",
            ])
            .status()
            .unwrap()
            .success());
        assert!(test_git_cmd(Some(&work_a))
            .args(["mv", "notes.txt", "renamed.pdf"])
            .status()
            .unwrap()
            .success());
        assert!(
            store_a.git_sync("should reject rename").is_err(),
            "staged rename deleting unrelated notes.txt must be rejected"
        );
        // Undo staged rename cleanly.
        assert!(test_git_cmd(Some(&work_a))
            .args(["reset", "--hard", "HEAD"])
            .status()
            .unwrap()
            .success());

        // 8. git_pull merges FETCH_HEAD even when remote fetch refspec maps to a custom ref.
        let store_b = SheetStore::open(StoreConfig {
            root: work_b.clone(),
            git: Some(GitConfig::new(url)),
        })
        .unwrap();
        assert!(test_git_cmd(Some(&work_b))
            .args([
                "config",
                "remote.origin.fetch",
                "+refs/heads/main:refs/remotes/origin/mirror-main",
            ])
            .status()
            .unwrap()
            .success());
        store_a
            .save_sheet_atomic("hero.pdf", b"%PDF-1.7\n%v-fetch-head\n", None, None, true)
            .unwrap();
        store_a
            .git_sync("advance main for FETCH_HEAD test")
            .unwrap();
        let pulled = store_b.git_pull().unwrap();
        assert!(pulled.updated, "pull should fast-forward via FETCH_HEAD");
        assert_eq!(
            store_b.read_sheet_bytes("hero.pdf").unwrap().2,
            b"%PDF-1.7\n%v-fetch-head\n"
        );

        // 9. wait_child_with_timeout bounds collection AND terminates grandchildren holding stderr open.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            use std::os::unix::process::CommandExt;

            // 9a. Non-UTF-8, control-char, and >240-byte paths are skipped during
            // discovery so every listed sheet identifier reopens cleanly.
            let non_utf8_name = std::ffi::OsStr::from_bytes(b"bad\xff.pdf");
            fs::write(work_a.join(non_utf8_name), b"%PDF-1.7\n%non-utf8\n").unwrap();
            let repl_name = "bad\u{FFFD}.pdf";
            fs::write(work_a.join(repl_name), b"%PDF-1.7\n%utf8-repl\n").unwrap();
            fs::write(work_a.join("bad\nnewline.pdf"), b"%PDF-1.7\n%nl\n").unwrap();
            let deep_dir = work_a.join("a".repeat(120)).join("b".repeat(120));
            fs::create_dir_all(&deep_dir).unwrap();
            fs::write(deep_dir.join("too-long.pdf"), b"%PDF-1.7\n%long\n").unwrap();
            let listed_paths: Vec<String> = store_a
                .list_sheets()
                .unwrap()
                .into_iter()
                .map(|s| s.path)
                .collect();
            assert_eq!(
                listed_paths.iter().filter(|p| *p == repl_name).count(),
                1,
                "non-UTF-8 file must not alias replacement-char filename"
            );
            assert!(
                !listed_paths.iter().any(|p| p.contains('\n')),
                "control-char filename must be skipped during discovery"
            );
            assert!(
                !listed_paths.iter().any(|p| p.len() > 240),
                "over-240-byte path must be skipped during discovery"
            );
            for p in &listed_paths {
                let (re_norm, _) = store_a.resolve_safe_pdf_path(p).unwrap();
                assert_eq!(&re_norm, p);
            }
            let mut stageable = Vec::new();
            collect_stageable_paths(&work_a, &work_a, &mut stageable).unwrap();
            assert_eq!(
                stageable.iter().filter(|p| *p == repl_name).count(),
                1,
                "non-UTF-8 file must be skipped during staging"
            );
            fs::remove_file(work_a.join(non_utf8_name)).unwrap();
            fs::remove_file(work_a.join(repl_name)).unwrap();
            fs::remove_file(work_a.join("bad\nnewline.pdf")).unwrap();
            fs::remove_dir_all(work_a.join("a".repeat(120))).unwrap();

            // 9b. Direct process-group signaling terminates BOTH:
            //     (i) a descendant holding stderr open after child exits, and
            //     (ii) a live child + descendant on the active timeout path.
            for (label, script) in [
                (
                    "exited-child-pipe-holder",
                    "sleep 30 >&2 & echo $! > PID; exit 0",
                ),
                (
                    "live-child-timeout",
                    "sleep 30 >&2 & echo $! > PID; exec sleep 30",
                ),
            ] {
                let pid_file = base.join(format!("{label}.pid"));
                let cmd_script = script.replace("PID", &pid_file.display().to_string());
                let mut cmd = Command::new("sh");
                cmd.process_group(0)
                    .args(["-c", &cmd_script])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let child = cmd.spawn().unwrap();
                let child_pid = i32::try_from(child.id()).unwrap();
                let started = Instant::now();
                let res = wait_child_with_timeout(child, Duration::from_millis(250), label);
                assert!(res.is_err(), "{label} should time out");
                assert!(
                    started.elapsed() < Duration::from_secs(3),
                    "{label} hung past deadline: {:?}",
                    started.elapsed()
                );
                let grandchild_pid: i32 = fs::read_to_string(&pid_file)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                for target_pid in [child_pid, grandchild_pid] {
                    let mut alive = true;
                    for _ in 0..40 {
                        let rc = unsafe { kill(target_pid, 0) };
                        if rc != 0 {
                            alive = false;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    assert!(
                        !alive,
                        "{label}: process {target_pid} survived kill_process_tree"
                    );
                }
            }
        }

        // 10. Two independent SheetStore instances sharing the same root serialize
        //     save_sheet_atomic and git_sync via `.mpmb-store.lock`, so no committed
        //     revision ever contains a mismatched PDF/sidecar pair.
        let sync_base = base.join("dual-instance");
        let sync_bare = sync_base.join("remote.git");
        let sync_work = sync_base.join("work");
        init_bare_remote(&sync_bare);
        let sync_url = sync_bare.to_string_lossy().into_owned();
        let writer_store = SheetStore::open(StoreConfig {
            root: sync_work.clone(),
            git: Some(GitConfig::new(sync_url.clone())),
        })
        .unwrap();
        writer_store
            .upload_sheet("pair.pdf", &valid_test_pdf("pair-v0"), false)
            .unwrap();
        writer_store
            .save_sheet_atomic(
                "pair.pdf",
                b"%PDF-1.7\n%v0\n",
                None,
                Some(&json!({"character": {"name": "Iter-0"}})),
                true,
            )
            .unwrap();
        writer_store.git_sync("initial pair").unwrap();

        let syncer_store = SheetStore::open(StoreConfig {
            root: sync_work.clone(),
            git: Some(GitConfig::new(sync_url)),
        })
        .unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let b1 = std::sync::Arc::clone(&barrier);
        let writer_handle = std::thread::spawn(move || {
            b1.wait();
            for i in 1..=12 {
                let pdf = format!("%PDF-1.7\n%dual-instance-iter-{i}\n");
                let sc = json!({"character": {"name": format!("Iter-{i}")}});
                let res = writer_store
                    .save_sheet_atomic("pair.pdf", pdf.as_bytes(), None, Some(&sc), true)
                    .unwrap();
                assert!(matches!(res, SaveResult::Saved { .. }));
            }
        });
        let b2 = std::sync::Arc::clone(&barrier);
        let syncer_handle = std::thread::spawn(move || {
            b2.wait();
            for i in 1..=6 {
                let _ = syncer_store.git_sync(&format!("sync-{i}")).unwrap();
            }
            syncer_store.git_sync("final-dual-sync").unwrap()
        });
        writer_handle.join().unwrap();
        let final_res = syncer_handle.join().unwrap();
        assert!(final_res.pushed || final_res.status == "clean");

        // Verify EVERY commit on remote `main` has a consistent PDF + sidecar `pdfSha256`.
        let revs_out = test_git_cmd(Some(&sync_bare))
            .args(["rev-list", "main"])
            .output()
            .unwrap();
        let revs = String::from_utf8(revs_out.stdout).unwrap();
        let mut checked_commits = 0usize;
        for rev in revs.lines().filter(|l| !l.trim().is_empty()) {
            let pdf_out = test_git_cmd(Some(&sync_bare))
                .args(["show", &format!("{rev}:pair.pdf")])
                .output()
                .unwrap();
            let sc_out = test_git_cmd(Some(&sync_bare))
                .args(["show", &format!("{rev}:pair.pdf.state.json")])
                .output()
                .unwrap();
            assert!(pdf_out.status.success() && sc_out.status.success());
            let sc_json: Value = serde_json::from_slice(&sc_out.stdout).unwrap();
            assert_eq!(
                sc_json["pdfSha256"].as_str(),
                Some(sha256_hex(&pdf_out.stdout).as_str()),
                "commit {rev} recorded mismatched PDF and sidecar"
            );
            checked_commits += 1;
        }
        assert!(checked_commits >= 2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn truncated_upload_is_rejected_and_preserves_pdf_and_sidecar_bytes() {
        let root = temp_dir("truncated-upload");
        let store = SheetStore::open(StoreConfig {
            root: root.clone(),
            git: None,
        })
        .unwrap();

        let original_pdf = valid_test_pdf("GoodSheet");
        let uploaded = store
            .upload_sheet("Beta.pdf", &original_pdf, false)
            .unwrap();
        let saved = store
            .save_sheet_atomic(
                "Beta.pdf",
                &original_pdf,
                Some(&uploaded.sha256),
                Some(&json!({"character": {"name": "BetaHero", "level": "6"}})),
                false,
            )
            .unwrap();
        assert!(matches!(
            saved,
            SaveResult::Saved {
                sidecar_written: true,
                ..
            }
        ));

        let pdf_path = store.root().join("Beta.pdf");
        let sidecar_path = SheetStore::sidecar_path_for(&pdf_path);
        let before_pdf = fs::read(&pdf_path).unwrap();
        let before_sidecar = fs::read(&sidecar_path).unwrap();

        // Attempting to overwrite with a truncated copy (first 40 bytes) MUST fail
        // and leave both Beta.pdf and Beta.pdf.state.json byte-identical.
        let truncated = &original_pdf[..40.min(original_pdf.len())];
        let err = store.upload_sheet("Beta.pdf", truncated, true).unwrap_err();
        assert!(
            format!("{err:#}").contains("not a valid readable"),
            "unexpected error for truncated upload: {err:#}"
        );
        assert_eq!(fs::read(&pdf_path).unwrap(), before_pdf);
        assert_eq!(fs::read(&sidecar_path).unwrap(), before_sidecar);
        // No stray staging files left behind.
        for entry in fs::read_dir(store.root()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(STAGING_PREFIX), "stray temp file: {name}");
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn git_sync_and_pull_fail_closed_after_external_branch_switch_or_detached_head() {
        let base = temp_dir("cross-branch-guard");
        let bare = base.join("remote.git");
        let work = base.join("work");
        init_bare_remote(&bare);
        let url = bare.to_string_lossy().into_owned();

        let store = SheetStore::open(StoreConfig {
            root: work.clone(),
            git: Some(GitConfig::new(url)),
        })
        .unwrap();
        store
            .upload_sheet("Alpha.pdf", &valid_test_pdf("Alpha"), false)
            .unwrap();
        let sync0 = store.git_sync("baseline").unwrap();
        assert!(sync0.pushed);

        let remote_main_before = String::from_utf8(
            test_git_cmd(Some(&bare))
                .args(["rev-parse", "refs/heads/main"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();

        // Externally switch the working copy to a different branch and commit Draft.pdf.
        assert!(test_git_cmd(Some(&work))
            .args(["checkout", "-b", "draft"])
            .status()
            .unwrap()
            .success());
        fs::write(work.join("Draft.pdf"), valid_test_pdf("Draft")).unwrap();
        assert!(test_git_cmd(Some(&work))
            .args(["add", "Draft.pdf"])
            .status()
            .unwrap()
            .success());
        assert!(test_git_cmd(Some(&work))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@local",
                "commit",
                "-m",
                "draft-only commit",
            ])
            .status()
            .unwrap()
            .success());

        // Both git_sync and git_pull MUST fail closed and leave remote main untouched.
        let sync_err = store.git_sync("should fail on draft").unwrap_err();
        assert!(
            format!("{sync_err:#}").contains("branch 'draft'"),
            "unexpected branch sync error: {sync_err:#}"
        );
        assert!(store.git_pull().is_err());

        let remote_main_after = String::from_utf8(
            test_git_cmd(Some(&bare))
                .args(["rev-parse", "refs/heads/main"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        assert_eq!(
            remote_main_after, remote_main_before,
            "remote main must not advance to draft branch commit"
        );

        // Detach HEAD and verify both git_sync and git_pull also fail closed.
        assert!(test_git_cmd(Some(&work))
            .args(["checkout", "--detach", "HEAD"])
            .status()
            .unwrap()
            .success());
        let detach_err = store.git_sync("should fail detached").unwrap_err();
        assert!(
            format!("{detach_err:#}").contains("detached HEAD"),
            "unexpected detached HEAD error: {detach_err:#}"
        );
        assert!(store.git_pull().is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn template_path_rules_and_create_sheet_from_template() {
        assert!(is_template_path("templates/MPMB-2024.pdf"));
        assert!(is_template_path("Templates/nested/blank.pdf"));
        assert!(!is_template_path("templates.pdf"));
        assert!(!is_template_path("aelar.pdf"));
        assert!(!is_template_path("campaigns/templates/aelar.pdf"));

        assert_eq!(
            normalize_new_character_path("  Aelar Stormwind  ").unwrap(),
            "Aelar Stormwind.pdf"
        );
        assert_eq!(
            normalize_new_character_path("party/Bryn.pdf").unwrap(),
            "party/Bryn.pdf"
        );
        assert!(normalize_new_character_path("").is_err());
        assert!(normalize_new_character_path("templates/Nope").is_err());
        assert!(normalize_new_character_path("Templates/Nope.pdf").is_err());
        assert!(normalize_new_character_path("../escape.pdf").is_err());

        let dir = temp_dir("template-copy");
        let store = SheetStore::open(StoreConfig {
            root: dir.clone(),
            git: None,
        })
        .unwrap();

        let tpl = store
            .upload_sheet(
                "templates/MPMB-2024-Blank.pdf",
                &valid_test_pdf("Blank"),
                false,
            )
            .unwrap();
        assert!(tpl.is_template);
        // Write a sidecar beside the template to ensure it is NOT copied to new characters.
        store
            .write_sidecar_atomic(
                "templates/MPMB-2024-Blank.pdf",
                &tpl.sha256,
                &json!({"character": {"name": "TemplateMeta"}}),
            )
            .unwrap();

        let created = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "Aelar")
            .unwrap();
        assert_eq!(created.path, "Aelar.pdf");
        assert!(!created.is_template);
        assert_eq!(created.sha256, tpl.sha256);
        assert!(!created.has_state_sidecar);

        // Duplicate creation always fails cleanly (create-only).
        let dup = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "Aelar")
            .unwrap_err();
        assert!(format!("{dup:#}").contains("already exists"));

        // Non-template source is rejected.
        let non_tpl = store
            .create_sheet_from_template("Aelar.pdf", "Clone")
            .unwrap_err();
        assert!(format!("{non_tpl:#}").contains("must be a template"));

        // Destination inside templates/ is rejected.
        let bad_dest = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "templates/Clone")
            .unwrap_err();
        assert!(format!("{bad_dest:#}").contains("inside templates/"));

        // prepare_template_copy fast-fails on existing destination without touching disk,
        // and publish_new_sheet_bytes atomically refuses to overwrite an existing file.
        let prep_dup = store
            .prepare_template_copy("templates/MPMB-2024-Blank.pdf", "Aelar")
            .unwrap_err();
        assert!(format!("{prep_dup:#}").contains("already exists"));
        let (dest_norm, _, bytes, _) = store
            .prepare_template_copy("templates/MPMB-2024-Blank.pdf", "RaceDest")
            .unwrap();
        assert_eq!(dest_norm, "RaceDest.pdf");
        assert!(!dir.join("RaceDest.pdf").exists());
        // Simulate a competing writer creating RaceDest.pdf before publish_new_sheet_bytes.
        let competing = valid_test_pdf("Competing");
        store
            .upload_sheet("RaceDest.pdf", &competing, false)
            .unwrap();
        let pub_err = store
            .publish_new_sheet_bytes(&dest_norm, &bytes)
            .unwrap_err();
        let pub_err_msg = format!("{pub_err:#}");
        assert!(pub_err_msg.contains("already exists"));
        assert!(
            !pub_err_msg.contains("overwrite=true"),
            "template publication conflict must not suggest overwrite=true: {pub_err_msg}"
        );
        // Upload duplicate conflicts must still include the overwrite=true hint.
        let upload_dup = store
            .upload_sheet("RaceDest.pdf", &bytes, false)
            .unwrap_err();
        assert!(
            format!("{upload_dup:#}").contains("overwrite=true"),
            "upload duplicate conflict should keep overwrite=true hint: {upload_dup:#}"
        );
        assert_eq!(fs::read(dir.join("RaceDest.pdf")).unwrap(), competing);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn template_create_invalidates_orphaned_primary_and_legacy_sidecars_and_reports_missing_template(
    ) {
        let dir = temp_dir("template-orphan-sidecars");
        let store = SheetStore::open(StoreConfig {
            root: dir.clone(),
            git: None,
        })
        .unwrap();

        let tpl = store
            .upload_sheet(
                "templates/MPMB-2024-Blank.pdf",
                &valid_test_pdf("Blank"),
                false,
            )
            .unwrap();

        // Missing template returns typed TemplateNotFoundError.
        let missing_err = store
            .prepare_template_copy("templates/Missing.pdf", "FreshHero")
            .unwrap_err();
        assert!(
            missing_err
                .downcast_ref::<TemplateNotFoundError>()
                .is_some(),
            "expected typed TemplateNotFoundError, got: {missing_err:#}"
        );

        // 1. Orphaned primary sidecar (<name>.pdf.state.json) matching template SHA-256.
        let primary_orphan = dir.join("OrphanPrimary.pdf.state.json");
        fs::write(
            &primary_orphan,
            serde_json::to_vec_pretty(&json!({
                "schema": "mpmb-sheet-state-v1",
                "pdfSha256": tpl.sha256,
                "character": { "name": "Stale Primary Hero", "classAndLevels": "Wizard 9", "level": "9" }
            }))
            .unwrap(),
        )
        .unwrap();
        let created_primary = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "OrphanPrimary")
            .unwrap();
        assert!(!created_primary.has_state_sidecar);
        assert_eq!(created_primary.character_name, None);
        assert_eq!(created_primary.class_and_levels, None);
        assert_eq!(created_primary.level, None);
        assert!(
            !primary_orphan.exists(),
            "orphaned primary sidecar should be invalidated"
        );

        // 2. Orphaned legacy sidecar (<stem>.state.json) matching template SHA-256.
        let legacy_hashed_orphan = dir.join("OrphanLegacyHashed.state.json");
        fs::write(
            &legacy_hashed_orphan,
            serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Stale Legacy Hashed", "classAndLevels": "Rogue 7", "level": "7" }
            }))
            .unwrap(),
        )
        .unwrap();
        let created_legacy_hashed = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "OrphanLegacyHashed")
            .unwrap();
        assert!(!created_legacy_hashed.has_state_sidecar);
        assert_eq!(created_legacy_hashed.character_name, None);
        assert_eq!(created_legacy_hashed.level, None);
        assert!(
            !legacy_hashed_orphan.exists(),
            "orphaned hashed legacy sidecar should be invalidated"
        );

        // 3. Orphaned pre-hash legacy sidecar (<stem>.state.json without pdfSha256/schema).
        let legacy_prehash_orphan = dir.join("OrphanLegacyPreHash.state.json");
        fs::write(
            &legacy_prehash_orphan,
            serde_json::to_vec_pretty(&json!({
                "character": { "name": "Stale Legacy PreHash", "classAndLevels": "Bard 5", "level": "5" }
            }))
            .unwrap(),
        )
        .unwrap();
        let created_legacy_prehash = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "OrphanLegacyPreHash")
            .unwrap();
        assert!(!created_legacy_prehash.has_state_sidecar);
        assert_eq!(created_legacy_prehash.character_name, None);
        assert_eq!(created_legacy_prehash.level, None);
        assert!(
            !legacy_prehash_orphan.exists(),
            "orphaned pre-hash legacy sidecar should be invalidated"
        );

        // 4. Duplicate create attempt must NEVER touch an existing sheet's sidecar.
        store
            .write_sidecar_atomic(
                "OrphanPrimary.pdf",
                &created_primary.sha256,
                &json!({"character": {"name": "Real Live Hero", "level": "3"}}),
            )
            .unwrap();
        let dup_err = store
            .publish_new_sheet_bytes("OrphanPrimary.pdf", &valid_test_pdf("Other"))
            .unwrap_err();
        assert!(format!("{dup_err:#}").contains("already exists"));
        let listed = store.list_sheets().unwrap();
        let live = listed
            .iter()
            .find(|s| s.path == "OrphanPrimary.pdf")
            .unwrap();
        assert!(live.has_state_sidecar);
        assert_eq!(live.character_name.as_deref(), Some("Real Live Hero"));

        // 5. Creating `Hero.pdf.pdf` must NOT delete `Hero.pdf`'s primary sidecar
        //    (`Hero.pdf.state.json`) and must NOT attach `Hero.pdf`'s metadata to
        //    `Hero.pdf.pdf` even when both share the exact same template hash.
        let hero_entry = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "Hero")
            .unwrap();
        store
            .write_sidecar_atomic(
                "Hero.pdf",
                &hero_entry.sha256,
                &json!({"character": {"name": "Original Hero", "level": "12"}}),
            )
            .unwrap();
        let hero_sidecar_path = dir.join("Hero.pdf.state.json");
        let hero_sidecar_bytes = fs::read(&hero_sidecar_path).unwrap();

        let double_pdf = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "Hero.pdf.pdf")
            .unwrap();
        assert_eq!(double_pdf.path, "Hero.pdf.pdf");
        assert!(
            !double_pdf.has_state_sidecar,
            "Hero.pdf.pdf must not attach Hero.pdf's primary sidecar as a legacy sidecar"
        );
        assert_eq!(double_pdf.character_name, None);
        assert_eq!(double_pdf.level, None);
        assert_eq!(
            fs::read(&hero_sidecar_path).unwrap(),
            hero_sidecar_bytes,
            "creating Hero.pdf.pdf must not modify or delete Hero.pdf.state.json"
        );
        let listed_after_double = store.list_sheets().unwrap();
        let hero_listed = listed_after_double
            .iter()
            .find(|s| s.path == "Hero.pdf")
            .unwrap();
        assert!(hero_listed.has_state_sidecar);
        assert_eq!(hero_listed.character_name.as_deref(), Some("Original Hero"));
        let double_listed = listed_after_double
            .iter()
            .find(|s| s.path == "Hero.pdf.pdf")
            .unwrap();
        assert!(!double_listed.has_state_sidecar);
        assert_eq!(double_listed.character_name, None);

        // 6. Real pre-PR upgrade case: when `PrePrHero.pdf` exists with an UNSTAMPED
        //    primary sidecar `PrePrHero.pdf.state.json` (no `pdfFileName`), creating
        //    `PrePrHero.pdf.pdf` is rejected with a conflict BEFORE publishing so the
        //    preexisting character's metadata is never hidden by ambiguity.
        let tpl_bytes = fs::read(dir.join("templates/MPMB-2024-Blank.pdf")).unwrap();
        store
            .upload_sheet("PrePrHero.pdf", &tpl_bytes, false)
            .unwrap();
        let pre_pr_sidecar_path = dir.join("PrePrHero.pdf.state.json");
        let pre_pr_sidecar_bytes = serde_json::to_vec_pretty(&json!({
            "schema": "mpmb-sheet-state/v1",
            "pdfSha256": tpl.sha256,
            "character": { "name": "Pre-PR Hero", "level": "13" }
        }))
        .unwrap();
        fs::write(&pre_pr_sidecar_path, &pre_pr_sidecar_bytes).unwrap();
        let pre_pr_before = store
            .list_sheets()
            .unwrap()
            .into_iter()
            .find(|s| s.path == "PrePrHero.pdf")
            .unwrap();
        assert!(pre_pr_before.has_state_sidecar);
        assert_eq!(pre_pr_before.character_name.as_deref(), Some("Pre-PR Hero"));
        assert_eq!(pre_pr_before.level.as_deref(), Some("13"));
        let pre_pr_err = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "PrePrHero.pdf.pdf")
            .unwrap_err();
        assert!(
            format!("{pre_pr_err:#}").contains("conflict"),
            "creating sibling that makes pre-PR unstamped sidecar ambiguous must conflict: {pre_pr_err:#}"
        );
        assert!(!dir.join("PrePrHero.pdf.pdf").exists());
        assert_eq!(
            fs::read(&pre_pr_sidecar_path).unwrap(),
            pre_pr_sidecar_bytes
        );
        let listed_pre_pr = store.list_sheets().unwrap();
        let pre_pr_listed = listed_pre_pr
            .iter()
            .find(|s| s.path == "PrePrHero.pdf")
            .unwrap();
        assert!(pre_pr_listed.has_state_sidecar);
        assert_eq!(pre_pr_listed.character_name.as_deref(), Some("Pre-PR Hero"));
        assert_eq!(pre_pr_listed.level.as_deref(), Some("13"));

        // 7. Reverse direction: when `Reverse.pdf.pdf` already exists with a legacy
        //    sidecar `Reverse.pdf.state.json`, creating `Reverse.pdf` is rejected with
        //    conflict BEFORE publishing so `Reverse.pdf.state.json` is neither deleted
        //    nor clobbered, and `Reverse.pdf.pdf` keeps its metadata.
        store
            .upload_sheet("Reverse.pdf.pdf", &tpl_bytes, false)
            .unwrap();
        let reverse_legacy_path = dir.join("Reverse.pdf.state.json");
        let reverse_legacy_bytes = serde_json::to_vec_pretty(&json!({
            "pdfSha256": tpl.sha256,
            "character": { "name": "Legacy Double PDF Owner", "level": "14" }
        }))
        .unwrap();
        fs::write(&reverse_legacy_path, &reverse_legacy_bytes).unwrap();
        let reverse_before = store
            .list_sheets()
            .unwrap()
            .into_iter()
            .find(|s| s.path == "Reverse.pdf.pdf")
            .unwrap();
        assert!(reverse_before.has_state_sidecar);
        assert_eq!(
            reverse_before.character_name.as_deref(),
            Some("Legacy Double PDF Owner")
        );
        assert_eq!(reverse_before.level.as_deref(), Some("14"));

        let reverse_err = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "Reverse")
            .unwrap_err();
        assert!(
            format!("{reverse_err:#}").contains("conflict"),
            "creating Reverse.pdf over Reverse.pdf.pdf's legacy sidecar must conflict: {reverse_err:#}"
        );
        assert!(!dir.join("Reverse.pdf").exists());
        assert_eq!(
            fs::read(&reverse_legacy_path).unwrap(),
            reverse_legacy_bytes,
            "Reverse.pdf.state.json bytes must remain untouched"
        );
        let listed_after_reverse = store.list_sheets().unwrap();
        let reverse_dbl_listed = listed_after_reverse
            .iter()
            .find(|s| s.path == "Reverse.pdf.pdf")
            .unwrap();
        assert!(reverse_dbl_listed.has_state_sidecar);
        assert_eq!(
            reverse_dbl_listed.character_name.as_deref(),
            Some("Legacy Double PDF Owner")
        );
        assert_eq!(reverse_dbl_listed.level.as_deref(), Some("14"));

        // 8. Later saves cannot clobber a shared legacy sidecar even if both PDFs
        //    already coexist externally on disk.
        let extern_pdf = dir.join("Extern.pdf");
        fs::write(&extern_pdf, &tpl_bytes).unwrap();
        fs::write(dir.join("Extern.pdf.pdf"), &tpl_bytes).unwrap();
        let extern_legacy_sc = dir.join("Extern.pdf.state.json");
        let extern_legacy_bytes = serde_json::to_vec_pretty(&json!({
            "pdfSha256": tpl.sha256,
            "character": { "name": "Extern Double Owner", "level": "16" }
        }))
        .unwrap();
        fs::write(&extern_legacy_sc, &extern_legacy_bytes).unwrap();
        let new_pdf_bytes = valid_test_pdf("ExternEdited");
        let save_err = store
            .save_sheet_atomic(
                "Extern.pdf",
                &new_pdf_bytes,
                Some(&tpl.sha256),
                Some(&json!({"character": {"name": "Clobber Attempt"}})),
                false,
            )
            .unwrap_err();
        assert!(
            format!("{save_err:#}").contains("conflict"),
            "save_sheet_atomic must not clobber shared legacy sidecar: {save_err:#}"
        );
        assert_eq!(fs::read(&extern_pdf).unwrap(), tpl_bytes);
        assert_eq!(fs::read(&extern_legacy_sc).unwrap(), extern_legacy_bytes);
        let sc_err = store
            .write_sidecar_atomic(
                "Extern.pdf",
                &tpl.sha256,
                &json!({"character": {"name": "Clobber Attempt"}}),
            )
            .unwrap_err();
        assert!(
            format!("{sc_err:#}").contains("conflict"),
            "write_sidecar_atomic must not clobber shared legacy sidecar: {sc_err:#}"
        );
        assert_eq!(fs::read(&extern_legacy_sc).unwrap(), extern_legacy_bytes);

        // 9. On case-sensitive filesystems, when `Sibling.PDF` exists with an unstamped
        //    legacy `Sibling.state.json`, creating `Sibling.pdf` is rejected with conflict
        //    BEFORE publishing so `Sibling.PDF` keeps its metadata and sidecar bytes.
        let sibling_upper = dir.join("Sibling.PDF");
        let sibling_lower = dir.join("Sibling.pdf");
        fs::write(&sibling_upper, &tpl_bytes).unwrap();
        if !sibling_lower.exists() {
            let sibling_legacy = dir.join("Sibling.state.json");
            let sibling_legacy_bytes = serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Upper Owner", "level": "11" }
            }))
            .unwrap();
            fs::write(&sibling_legacy, &sibling_legacy_bytes).unwrap();
            let sibling_before = store
                .list_sheets()
                .unwrap()
                .into_iter()
                .find(|s| s.path == "Sibling.PDF")
                .unwrap();
            assert!(sibling_before.has_state_sidecar);
            assert_eq!(
                sibling_before.character_name.as_deref(),
                Some("Upper Owner")
            );
            assert_eq!(sibling_before.level.as_deref(), Some("11"));
            let sibling_err = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "Sibling")
                .unwrap_err();
            assert!(
                format!("{sibling_err:#}").contains("conflict"),
                "creating case-variant sibling over shared unstamped legacy sidecar must conflict: {sibling_err:#}"
            );
            assert!(!sibling_lower.exists());
            assert_eq!(
                fs::read(&sibling_legacy).unwrap(),
                sibling_legacy_bytes,
                "legacy sidecar belonging to Sibling.PDF must not be deleted or modified"
            );
            let listed_after_sibling = store.list_sheets().unwrap();
            let sibling_upper_listed = listed_after_sibling
                .iter()
                .find(|s| s.path == "Sibling.PDF")
                .unwrap();
            assert!(sibling_upper_listed.has_state_sidecar);
            assert_eq!(
                sibling_upper_listed.character_name.as_deref(),
                Some("Upper Owner")
            );
            assert_eq!(sibling_upper_listed.level.as_deref(), Some("11"));
        }

        // 10. Unremovable orphaned sidecar fails cleanly before publication AND retrying
        //     the same name succeeds cleanly once the orphan is unlocked/removable.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            const FILE_SHARE_WRITE: u32 = 0x0000_0002;
            let locked_orphan = dir.join("LockedOrphan.pdf.state.json");
            let locked_orphan_bytes = serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Locked Stale Hero" }
            }))
            .unwrap();
            fs::write(&locked_orphan, &locked_orphan_bytes).unwrap();
            // Hold a real Windows handle denying FILE_SHARE_DELETE (read/write sharing only)
            // so `fs::remove_file` deterministically fails while the sidecar stays readable.
            let lock_handle = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&locked_orphan)
                .unwrap();
            let locked_err = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "LockedOrphan")
                .unwrap_err();
            assert!(
                format!("{locked_err:#}").contains("failed to remove stale sidecar"),
                "expected stale sidecar removal error, got: {locked_err:#}"
            );
            assert!(
                !dir.join("LockedOrphan.pdf").exists(),
                "destination PDF must not be published when orphaned sidecar cannot be removed"
            );
            assert_eq!(fs::read(&locked_orphan).unwrap(), locked_orphan_bytes);
            assert!(
                !store
                    .list_sheets()
                    .unwrap()
                    .iter()
                    .any(|s| s.path == "LockedOrphan.pdf"),
                "failed create must not appear in sheet listing"
            );
            drop(lock_handle);
            let retried = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "LockedOrphan")
                .unwrap();
            assert_eq!(retried.path, "LockedOrphan.pdf");
            assert!(!retried.has_state_sidecar);
            assert_eq!(retried.character_name, None);
            assert!(!locked_orphan.exists());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = dir.join("readonly-orphan-dir");
            fs::create_dir_all(&ro_dir).unwrap();
            let locked_orphan = ro_dir.join("LockedOrphan.pdf.state.json");
            let locked_orphan_bytes = serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Locked Stale Hero" }
            }))
            .unwrap();
            fs::write(&locked_orphan, &locked_orphan_bytes).unwrap();
            // Stage the upload while the directory is writable, then make the directory
            // read-only so `commit_staged_upload` deterministically hits the failed
            // `remove_file` path inside `invalidate_sidecars_for` BEFORE `publish_create_new`.
            let (norm, mut staged) = store
                .start_staged_upload("readonly-orphan-dir/LockedOrphan.pdf")
                .unwrap();
            staged.write_chunk(&tpl_bytes).unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
            let commit_res = store.commit_staged_upload(&norm, staged, false);
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
            // Skip failure assertion only when running as UID 0 (root bypasses 0555 dir checks).
            if locked_orphan.exists() {
                let err = commit_res.unwrap_err();
                assert!(
                    format!("{err:#}").contains("failed to remove stale sidecar"),
                    "expected stale sidecar removal error, got: {err:#}"
                );
                assert!(
                    !ro_dir.join("LockedOrphan.pdf").exists(),
                    "destination PDF must not be published when orphaned sidecar removal fails"
                );
                assert_eq!(fs::read(&locked_orphan).unwrap(), locked_orphan_bytes);
                let listed_after_fail = store.list_sheets().unwrap();
                assert!(
                    !listed_after_fail
                        .iter()
                        .any(|s| s.path == "readonly-orphan-dir/LockedOrphan.pdf"),
                    "failed create must not appear in sheet listing"
                );
                // Once directory is writable again, retrying the exact same destination succeeds cleanly.
                let retried = store
                    .create_sheet_from_template(
                        "templates/MPMB-2024-Blank.pdf",
                        "readonly-orphan-dir/LockedOrphan",
                    )
                    .unwrap();
                assert_eq!(retried.path, "readonly-orphan-dir/LockedOrphan.pdf");
                assert!(!retried.has_state_sidecar);
                assert_eq!(retried.character_name, None);
                assert!(!locked_orphan.exists());
            }

            // 11. Write+exec, non-enumerable directory (`0o333`): directory enumeration
            //     fails closed so an existing sibling's sidecar is NEVER deleted as an
            //     apparent orphan and creation aborts cleanly.
            let wo_dir = dir.join("write-only-dir");
            fs::create_dir_all(&wo_dir).unwrap();
            let wo_upper = wo_dir.join("WoSibling.PDF");
            let wo_lower = wo_dir.join("WoSibling.pdf");
            fs::write(&wo_upper, &tpl_bytes).unwrap();
            if !wo_lower.exists() {
                let wo_legacy = wo_dir.join("WoSibling.state.json");
                let wo_legacy_bytes = serde_json::to_vec_pretty(&json!({
                    "pdfSha256": tpl.sha256,
                    "character": { "name": "WriteOnly Sibling", "level": "17" }
                }))
                .unwrap();
                fs::write(&wo_legacy, &wo_legacy_bytes).unwrap();
                let wo_before = store
                    .list_sheets()
                    .unwrap()
                    .into_iter()
                    .find(|s| s.path == "write-only-dir/WoSibling.PDF")
                    .unwrap();
                assert!(wo_before.has_state_sidecar);
                assert_eq!(
                    wo_before.character_name.as_deref(),
                    Some("WriteOnly Sibling")
                );
                assert_eq!(wo_before.level.as_deref(), Some("17"));

                // Stage while writable+readable, then drop read bit (`0o333`) so
                // `read_dir` fails while `lstat`, `unlink`, and `hard_link` would succeed.
                let (wo_norm, mut wo_staged) = store
                    .start_staged_upload("write-only-dir/WoSibling.pdf")
                    .unwrap();
                wo_staged.write_chunk(&tpl_bytes).unwrap();
                fs::set_permissions(&wo_dir, fs::Permissions::from_mode(0o333)).unwrap();
                let read_dir_blocked = fs::read_dir(&wo_dir).is_err();
                let wo_create_res = store.create_sheet_from_template(
                    "templates/MPMB-2024-Blank.pdf",
                    "write-only-dir/WoSibling",
                );
                let wo_commit_res = store.commit_staged_upload(&wo_norm, wo_staged, false);
                fs::set_permissions(&wo_dir, fs::Permissions::from_mode(0o755)).unwrap();
                if read_dir_blocked {
                    let create_err = wo_create_res.unwrap_err();
                    assert!(
                        format!("{create_err:#}").contains("failed to inspect directory"),
                        "expected fail-closed ownership scan error on create, got: {create_err:#}"
                    );
                    let commit_err = wo_commit_res.unwrap_err();
                    assert!(
                        format!("{commit_err:#}").contains("failed to inspect directory"),
                        "expected fail-closed ownership scan error on commit, got: {commit_err:#}"
                    );
                    assert!(
                        !wo_lower.exists(),
                        "destination PDF must not be created when ownership scan fails"
                    );
                    assert_eq!(
                        fs::read(&wo_legacy).unwrap(),
                        wo_legacy_bytes,
                        "sibling legacy sidecar must NOT be deleted when directory enumeration fails"
                    );
                    let wo_after = store
                        .list_sheets()
                        .unwrap()
                        .into_iter()
                        .find(|s| s.path == "write-only-dir/WoSibling.PDF")
                        .unwrap();
                    assert!(wo_after.has_state_sidecar);
                    assert_eq!(
                        wo_after.character_name.as_deref(),
                        Some("WriteOnly Sibling")
                    );
                    assert_eq!(wo_after.level.as_deref(), Some("17"));
                }
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn publish_create_new_is_atomic_and_refuses_overwrite_without_copy_fallback() {
        let dir = temp_dir("publish-create-new");
        let target = dir.join("Hero.pdf");
        let payload = valid_test_pdf("Hero");

        // 1. StagedUpload::publish_create_new publishes atomically and cleans up staging file.
        let mut staged = StagedUpload::create(&target).unwrap();
        staged.write_chunk(&payload).unwrap();
        staged.finish().unwrap();
        staged.publish_create_new(&target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), payload);
        let leftover_tmp = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(STAGING_PREFIX));
        assert!(!leftover_tmp, "staging temp file must be cleaned up");

        // 2. publish_create_new refuses to overwrite an existing destination, keeps its
        //    bytes intact, and removes the staging temp file.
        let mut staged2 = StagedUpload::create(&target).unwrap();
        staged2.write_chunk(&valid_test_pdf("Other")).unwrap();
        staged2.finish().unwrap();
        let err = staged2.publish_create_new(&target).unwrap_err();
        assert!(
            err.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists),
            "expected AlreadyExists, got: {err:#}"
        );
        assert_eq!(fs::read(&target).unwrap(), payload);
        let leftover_tmp2 = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(STAGING_PREFIX));
        assert!(
            !leftover_tmp2,
            "staging temp file must be cleaned up after AlreadyExists"
        );

        // 3. Failing atomic publication into a missing parent fails cleanly without leaving
        //    any partial destination file or staging file behind.
        let missing_dest = dir.join("no-such-dir").join("Ghost.pdf");
        let mut staged3 = StagedUpload::create(&target).unwrap();
        staged3.write_chunk(&payload).unwrap();
        staged3.finish().unwrap();
        assert!(staged3.publish_create_new(&missing_dest).is_err());
        assert!(!missing_dest.exists());
        let leftover_tmp3 = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(STAGING_PREFIX));
        assert!(
            !leftover_tmp3,
            "staging temp file must be cleaned up after publish error"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwrite_upload_and_sidecarless_save_enforce_absent_pdf_conflicts_and_survive_post_publish_read_error(
    ) {
        let dir = temp_dir("overwrite-save-post-publish");
        let store = SheetStore::open(StoreConfig {
            root: dir.clone(),
            git: None,
        })
        .unwrap();

        let tpl_bytes = valid_test_pdf("Blank");
        let tpl = store
            .upload_sheet("templates/MPMB-2024-Blank.pdf", &tpl_bytes, false)
            .unwrap();

        // 1. Overwrite=true upload on an ABSENT destination must reject creating `Hero.pdf`
        //    when unstamped `Hero.pdf.state.json` belongs to `Hero.pdf.pdf`, leaving
        //    `Hero.pdf.pdf`'s sidecar and metadata untouched.
        store
            .upload_sheet("Hero.pdf.pdf", &tpl_bytes, false)
            .unwrap();
        let hero_legacy_sc = dir.join("Hero.pdf.state.json");
        let hero_legacy_bytes = serde_json::to_vec_pretty(&json!({
            "pdfSha256": tpl.sha256,
            "character": { "name": "Existing Double Owner", "level": "8" }
        }))
        .unwrap();
        fs::write(&hero_legacy_sc, &hero_legacy_bytes).unwrap();

        let ov_err = store
            .upload_sheet("Hero.pdf", &tpl_bytes, true)
            .unwrap_err();
        assert!(
            format!("{ov_err:#}").contains("conflict"),
            "overwrite=true upload on absent PDF colliding with sibling sidecar must conflict: {ov_err:#}"
        );
        assert!(!dir.join("Hero.pdf").exists());
        assert_eq!(fs::read(&hero_legacy_sc).unwrap(), hero_legacy_bytes);

        // 2. save_sheet_atomic without a state_sidecar payload on an ABSENT destination must
        //    likewise reject recreating `Hero.pdf`.
        let save_err = store
            .save_sheet_atomic("Hero.pdf", &tpl_bytes, None, None, true)
            .unwrap_err();
        assert!(
            format!("{save_err:#}").contains("conflict"),
            "sidecarless save_sheet_atomic on absent PDF colliding with sibling sidecar must conflict: {save_err:#}"
        );
        assert!(!dir.join("Hero.pdf").exists());
        assert_eq!(fs::read(&hero_legacy_sc).unwrap(), hero_legacy_bytes);

        let listed = store.list_sheets().unwrap();
        let dbl = listed.iter().find(|s| s.path == "Hero.pdf.pdf").unwrap();
        assert!(dbl.has_state_sidecar);
        assert_eq!(dbl.character_name.as_deref(), Some("Existing Double Owner"));
        assert_eq!(dbl.level.as_deref(), Some("8"));

        // Replacing an EXISTING PDF with overwrite=true still succeeds normally.
        let replacement = valid_test_pdf("Replacement");
        let replaced = store
            .upload_sheet("Hero.pdf.pdf", &replacement, true)
            .unwrap();
        assert_eq!(replaced.path, "Hero.pdf.pdf");
        assert_eq!(replaced.sha256, sha256_hex(&replacement));

        // 3. Absent-destination overwrite=true upload and sidecarless save_sheet_atomic
        //    both clear removable matching-hash orphans AND fail cleanly before publishing
        //    when a matching-hash orphan is locked/unremovable (succeeding on retry).
        let ov_orphan = dir.join("OverwriteOrphan.pdf.state.json");
        fs::write(
            &ov_orphan,
            serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Stale Overwrite Orphan", "level": "6" }
            }))
            .unwrap(),
        )
        .unwrap();
        let ov_created = store
            .upload_sheet("OverwriteOrphan.pdf", &tpl_bytes, true)
            .unwrap();
        assert!(!ov_created.has_state_sidecar);
        assert_eq!(ov_created.character_name, None);
        assert!(!ov_orphan.exists());

        let save_orphan = dir.join("SaveOrphan.pdf.state.json");
        let save_legacy_orphan = dir.join("SaveOrphan.state.json");
        for p in [&save_orphan, &save_legacy_orphan] {
            fs::write(
                p,
                serde_json::to_vec_pretty(&json!({
                    "pdfSha256": tpl.sha256,
                    "character": { "name": "Stale Save Orphan", "level": "7" }
                }))
                .unwrap(),
            )
            .unwrap();
        }
        let save_res = store
            .save_sheet_atomic("SaveOrphan.pdf", &tpl_bytes, None, None, true)
            .unwrap();
        assert!(matches!(save_res, SaveResult::Saved { .. }));
        assert!(!save_orphan.exists());
        assert!(!save_legacy_orphan.exists());
        let save_listed = store
            .list_sheets()
            .unwrap()
            .into_iter()
            .find(|s| s.path == "SaveOrphan.pdf")
            .unwrap();
        assert!(!save_listed.has_state_sidecar);
        assert_eq!(save_listed.character_name, None);

        // Locked/unremovable matching-hash orphans for BOTH overwrite=true upload and
        // sidecarless save_sheet_atomic abort before publishing and succeed cleanly on retry.
        for (sheet_name, via_save) in [
            ("LockedOverwriteOrphan.pdf", false),
            ("LockedSaveOrphan.pdf", true),
        ] {
            let locked_sc = dir.join(format!("{sheet_name}.state.json"));
            let locked_bytes = serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Locked Matching Orphan", "level": "9" }
            }))
            .unwrap();
            fs::write(&locked_sc, &locked_bytes).unwrap();

            #[cfg(windows)]
            let lock_guard = {
                use std::os::windows::fs::OpenOptionsExt;
                const FILE_SHARE_READ: u32 = 0x0000_0001;
                const FILE_SHARE_WRITE: u32 = 0x0000_0002;
                fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .open(&locked_sc)
                    .unwrap()
            };
            #[cfg(unix)]
            let lock_guard = {
                let canonical_sc = dir
                    .canonicalize()
                    .unwrap_or_else(|_| dir.clone())
                    .join(format!("{sheet_name}.state.json"));
                fail_sidecar_remove_for_path(canonical_sc)
            };

            let err = if via_save {
                store
                    .save_sheet_atomic(sheet_name, &tpl_bytes, None, None, true)
                    .unwrap_err()
            } else {
                store
                    .upload_sheet(sheet_name, &tpl_bytes, true)
                    .unwrap_err()
            };
            assert!(
                format!("{err:#}").contains("failed to remove stale sidecar"),
                "expected stale sidecar removal error for {sheet_name}, got: {err:#}"
            );
            assert!(
                !dir.join(sheet_name).exists(),
                "{sheet_name} must not be published when orphan removal fails"
            );
            assert_eq!(fs::read(&locked_sc).unwrap(), locked_bytes);

            drop(lock_guard);
            if via_save {
                let retried = store
                    .save_sheet_atomic(sheet_name, &tpl_bytes, None, None, true)
                    .unwrap();
                assert!(matches!(retried, SaveResult::Saved { .. }));
            } else {
                let retried = store.upload_sheet(sheet_name, &tpl_bytes, true).unwrap();
                assert!(!retried.has_state_sidecar);
                assert_eq!(retried.character_name, None);
            }
            assert!(!locked_sc.exists());
            let listed_retry = store
                .list_sheets()
                .unwrap()
                .into_iter()
                .find(|s| s.path == sheet_name)
                .unwrap();
            assert!(!listed_retry.has_state_sidecar);
            assert_eq!(listed_retry.character_name, None);
        }

        // 4. Overlapping path-scoped fault guards never interfere with each other:
        //    dropping one path's guard clears only its own path while another active
        //    path remains armed.
        #[cfg(unix)]
        {
            let sc_a = dir.join("OverlapA.pdf.state.json");
            let sc_b = dir.join("OverlapB.pdf.state.json");
            for sc in [&sc_a, &sc_b] {
                fs::write(
                    sc,
                    serde_json::to_vec_pretty(&json!({
                        "pdfSha256": tpl.sha256,
                        "character": { "name": "Overlap Orphan" }
                    }))
                    .unwrap(),
                )
                .unwrap();
            }
            let canon_dir = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            let guard_a = fail_sidecar_remove_for_path(canon_dir.join("OverlapA.pdf.state.json"));
            let guard_b = fail_sidecar_remove_for_path(canon_dir.join("OverlapB.pdf.state.json"));
            assert!(store
                .upload_sheet("OverlapA.pdf", &tpl_bytes, true)
                .is_err());
            assert!(store
                .upload_sheet("OverlapB.pdf", &tpl_bytes, true)
                .is_err());
            // Dropping guard_a must NOT disarm guard_b.
            drop(guard_a);
            assert!(store.upload_sheet("OverlapA.pdf", &tpl_bytes, true).is_ok());
            assert!(
                store
                    .upload_sheet("OverlapB.pdf", &tpl_bytes, true)
                    .is_err(),
                "dropping guard_a must not clear guard_b"
            );
            drop(guard_b);
            assert!(store.upload_sheet("OverlapB.pdf", &tpl_bytes, true).is_ok());
        }

        // 5. If post-publish `sheet_entry_from_path` fails after commit, `commit_staged_upload`
        //    must STILL return Ok(committed_entry) with exact size/hash and keep the published file.
        let canon_dir = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        let post_target = dir.join("PostPublishOk.pdf");
        let post_other = dir.join("PostPublishOther.pdf");
        let post_bytes = valid_test_pdf("PostPublishOk");
        let expected_sha = sha256_hex(&post_bytes);
        let guard_post_a = fail_post_publish_read_for_path(canon_dir.join("PostPublishOk.pdf"));
        let guard_post_b = fail_post_publish_read_for_path(canon_dir.join("PostPublishOther.pdf"));
        assert!(FAIL_POST_PUBLISH_READ_PATHS
            .lock()
            .unwrap()
            .contains_key(&canon_dir.join("PostPublishOk.pdf")));
        assert!(FAIL_POST_PUBLISH_READ_PATHS
            .lock()
            .unwrap()
            .contains_key(&canon_dir.join("PostPublishOther.pdf")));
        drop(guard_post_b);
        assert!(
            FAIL_POST_PUBLISH_READ_PATHS
                .lock()
                .unwrap()
                .contains_key(&canon_dir.join("PostPublishOk.pdf")),
            "dropping another path's guard must keep PostPublishOk.pdf armed"
        );
        let entry = store
            .publish_new_sheet_bytes("PostPublishOk.pdf", &post_bytes)
            .unwrap();
        drop(guard_post_a);
        assert!(!post_other.exists());
        assert_eq!(entry.path, "PostPublishOk.pdf");
        assert_eq!(entry.size_bytes, post_bytes.len() as u64);
        assert_eq!(entry.sha256, expected_sha);
        assert!(!entry.has_state_sidecar);
        assert_eq!(fs::read(&post_target).unwrap(), post_bytes);

        // 6. File-identity sidecar ownership checks:
        //    - On Windows NTFS, non-ASCII case aliases (`Élodie.pdf.pdf` owning
        //      `Élodie.pdf.state.json` vs creating `élodie.pdf`) share one FileId and
        //      must conflict without deleting the existing sheet's sidecar.
        //    - On Unix, two differently named sidecar paths hard-linked to the same
        //      `(dev, ino)` simulate a case-insensitive mount alias and must conflict.
        //    - When file identity cannot be determined for an existing sidecar, creation
        //      must fail closed without deleting the sidecar.
        #[cfg(windows)]
        {
            store
                .upload_sheet("Élodie.pdf.pdf", &tpl_bytes, false)
                .unwrap();
            let ntfs_sc = dir.join("Élodie.pdf.state.json");
            let ntfs_bytes = serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Élodie NTFS Owner", "level": "12" }
            }))
            .unwrap();
            fs::write(&ntfs_sc, &ntfs_bytes).unwrap();
            let alias_sc = dir.join("élodie.pdf.state.json");
            let has_case_alias = matches!(
                (file_identity(&ntfs_sc), file_identity(&alias_sc)),
                (Ok(a), Ok(b)) if a == b
            );
            if !has_case_alias {
                // If the temp directory is case-sensitive NTFS, create a hard link so
                // file-identity alias detection is still exercised deterministically.
                fs::hard_link(&ntfs_sc, &alias_sc).unwrap();
            }
            assert_eq!(
                file_identity(&ntfs_sc).unwrap(),
                file_identity(&alias_sc).unwrap(),
                "aliased sidecar paths must report identical 128-bit FileIdInfo"
            );
            // Verify `canonical_dir_entry_name` works with canonicalized Win32 verbatim
            // paths (`\\?\...`) produced by `SheetStore::open`'s `root.canonicalize()`,
            // while still rejecting wildcard characters in actual filename components.
            let canon_ntfs_sc = canon_dir.join("Élodie.pdf.state.json");
            let canon_alias_sc = canon_dir.join("élodie.pdf.state.json");
            assert_eq!(
                canonical_dir_entry_name(&canon_ntfs_sc).unwrap(),
                std::ffi::OsStr::new("Élodie.pdf.state.json")
            );
            if has_case_alias {
                assert_eq!(
                    canonical_dir_entry_name(&canon_alias_sc).unwrap(),
                    std::ffi::OsStr::new("Élodie.pdf.state.json")
                );
            }
            assert_eq!(
                canonical_dir_entry_name(&canon_dir.join("bad?name.pdf"))
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::InvalidInput
            );
            assert_eq!(
                canonical_dir_entry_name(&canon_dir.join("bad*name.pdf"))
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::InvalidInput
            );
            let err_create = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "élodie")
                .unwrap_err();
            assert!(
                format!("{err_create:#}").contains("conflict"),
                "NTFS non-ASCII case alias must conflict: {err_create:#}"
            );
            let err_ov = store
                .upload_sheet("élodie.pdf", &tpl_bytes, true)
                .unwrap_err();
            assert!(
                format!("{err_ov:#}").contains("conflict"),
                "NTFS overwrite on absent non-ASCII alias must conflict: {err_ov:#}"
            );
            assert!(!dir.join("élodie.pdf").exists());
            assert_eq!(fs::read(&ntfs_sc).unwrap(), ntfs_bytes);
            let listed_ntfs = store
                .list_sheets()
                .unwrap()
                .into_iter()
                .find(|s| s.path == "Élodie.pdf.pdf")
                .unwrap();
            assert!(listed_ntfs.has_state_sidecar);
            assert_eq!(
                listed_ntfs.character_name.as_deref(),
                Some("Élodie NTFS Owner")
            );
            assert_eq!(listed_ntfs.level.as_deref(), Some("12"));

            // Distinct filename resolving to no shared file still succeeds and reports a
            // distinct 128-bit FileIdInfo.
            let distinct = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "ÉlodieOther")
                .unwrap();
            assert_eq!(distinct.path, "ÉlodieOther.pdf");
            assert!(!distinct.has_state_sidecar);
            assert_ne!(
                file_identity(&dir.join("Élodie.pdf.pdf")).unwrap(),
                file_identity(&dir.join("ÉlodieOther.pdf")).unwrap(),
                "distinct files must report distinct 128-bit FileIdInfo"
            );
        }
        #[cfg(unix)]
        {
            store
                .upload_sheet("AliasOwner.pdf", &tpl_bytes, false)
                .unwrap();
            let owner_sc = dir.join("AliasOwner.pdf.state.json");
            let owner_sc_bytes = serde_json::to_vec_pretty(&json!({
                "pdfSha256": tpl.sha256,
                "character": { "name": "Inode Alias Owner", "level": "15" }
            }))
            .unwrap();
            fs::write(&owner_sc, &owner_sc_bytes).unwrap();
            // Hard-link a differently named sidecar path to the exact same `(dev, ino)`
            // to exercise case-insensitive-mount aliasing deterministically on Linux ext4.
            let aliased_sc = dir.join("AliasTarget.pdf.state.json");
            fs::hard_link(&owner_sc, &aliased_sc).unwrap();
            assert_eq!(
                file_identity(&owner_sc).unwrap(),
                file_identity(&aliased_sc).unwrap()
            );
            let err_create = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "AliasTarget")
                .unwrap_err();
            assert!(
                format!("{err_create:#}").contains("conflict"),
                "same-inode sidecar alias must conflict: {err_create:#}"
            );
            let err_ov = store
                .upload_sheet("AliasTarget.pdf", &tpl_bytes, true)
                .unwrap_err();
            assert!(
                format!("{err_ov:#}").contains("conflict"),
                "overwrite on absent same-inode alias must conflict: {err_ov:#}"
            );
            assert!(!dir.join("AliasTarget.pdf").exists());
            assert_eq!(fs::read(&owner_sc).unwrap(), owner_sc_bytes);
            let listed_owner = store
                .list_sheets()
                .unwrap()
                .into_iter()
                .find(|s| s.path == "AliasOwner.pdf")
                .unwrap();
            assert!(listed_owner.has_state_sidecar);
            assert_eq!(
                listed_owner.character_name.as_deref(),
                Some("Inode Alias Owner")
            );
            assert_eq!(listed_owner.level.as_deref(), Some("15"));

            // Distinct filename with no aliased sidecar still succeeds and has distinct ID.
            let distinct = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "DistinctTarget")
                .unwrap();
            assert_eq!(distinct.path, "DistinctTarget.pdf");
            assert!(!distinct.has_state_sidecar);
            assert_ne!(
                file_identity(&dir.join("AliasOwner.pdf")).unwrap(),
                file_identity(&dir.join("DistinctTarget.pdf")).unwrap()
            );
        }

        // 7. Hard-linked sibling PDFs (`HardHero.pdf` and `HardHero.pdf.pdf` sharing one
        //    underlying file identity) remain distinct directory entries:
        //    - `sidecar_claimed_by_other_pdf` must NOT skip `HardHero.pdf.pdf` when
        //      checking writes for `HardHero.pdf`; writing `HardHero.pdf`'s sidecar must
        //      fail with conflict and leave `HardHero.pdf.pdf`'s legacy sidecar bytes intact.
        //    - `owner_name_matches_pdf` must NOT treat a hard-linked sibling as the stamped
        //      sheet in Library listing (in either stamp direction).
        {
            store
                .upload_sheet("HardHero.pdf.pdf", &tpl_bytes, false)
                .unwrap();
            fs::hard_link(dir.join("HardHero.pdf.pdf"), dir.join("HardHero.pdf")).unwrap();
            assert_eq!(
                file_identity(&dir.join("HardHero.pdf.pdf")).unwrap(),
                file_identity(&dir.join("HardHero.pdf")).unwrap(),
                "fixture expects HardHero.pdf and HardHero.pdf.pdf to share FileId"
            );
            let shared_sc = dir.join("HardHero.pdf.state.json");
            let sibling_sc_bytes = serde_json::to_vec_pretty(&json!({
                "pdfFileName": "HardHero.pdf.pdf",
                "pdfSha256": tpl.sha256,
                "character": { "name": "Hard-Linked Sibling Owner", "level": "19" }
            }))
            .unwrap();
            fs::write(&shared_sc, &sibling_sc_bytes).unwrap();

            // Library attributes the sidecar ONLY to `HardHero.pdf.pdf`, not `HardHero.pdf`.
            let listed = store.list_sheets().unwrap();
            let listed_dbl = listed
                .iter()
                .find(|s| s.path == "HardHero.pdf.pdf")
                .unwrap();
            assert!(listed_dbl.has_state_sidecar);
            assert_eq!(
                listed_dbl.character_name.as_deref(),
                Some("Hard-Linked Sibling Owner")
            );
            assert_eq!(listed_dbl.level.as_deref(), Some("19"));
            let listed_single = listed.iter().find(|s| s.path == "HardHero.pdf").unwrap();
            assert!(!listed_single.has_state_sidecar);
            assert_eq!(listed_single.character_name, None);

            // Writing a sidecar for `HardHero.pdf` must fail with conflict and preserve
            // `HardHero.pdf.pdf`'s original sidecar bytes verbatim.
            let sc_err = store
                .write_sidecar_atomic(
                    "HardHero.pdf",
                    &tpl.sha256,
                    &json!({ "character": { "name": "Clobber Attempt", "level": "1" } }),
                )
                .unwrap_err();
            assert!(
                sc_err
                    .chain()
                    .any(|c| c.downcast_ref::<SidecarConflictError>().is_some()),
                "hard-linked sibling sidecar write must fail with SidecarConflictError: {sc_err:#}"
            );
            assert_eq!(fs::read(&shared_sc).unwrap(), sibling_sc_bytes);

            let save_err = store
                .save_sheet_atomic(
                    "HardHero.pdf",
                    &tpl_bytes,
                    Some(&tpl.sha256),
                    Some(&json!({ "character": { "name": "Clobber Save", "level": "2" } })),
                    false,
                )
                .unwrap_err();
            assert!(
                save_err
                    .chain()
                    .any(|c| c.downcast_ref::<SidecarConflictError>().is_some()),
                "save_sheet_atomic on hard-linked sibling must reject clobbering sidecar: {save_err:#}"
            );
            assert_eq!(fs::read(&shared_sc).unwrap(), sibling_sc_bytes);

            // Reverse stamp direction: stamped for `HardHero.pdf`, `HardHero.pdf.pdf` must
            // NOT adopt `HardHero.pdf`'s metadata even though both share one PDF FileId.
            let single_sc_bytes = serde_json::to_vec_pretty(&json!({
                "pdfFileName": "HardHero.pdf",
                "pdfSha256": tpl.sha256,
                "character": { "name": "Hard-Linked Primary Owner", "level": "7" }
            }))
            .unwrap();
            fs::write(&shared_sc, &single_sc_bytes).unwrap();
            let listed_rev = store.list_sheets().unwrap();
            let listed_rev_single = listed_rev
                .iter()
                .find(|s| s.path == "HardHero.pdf")
                .unwrap();
            assert!(listed_rev_single.has_state_sidecar);
            assert_eq!(
                listed_rev_single.character_name.as_deref(),
                Some("Hard-Linked Primary Owner")
            );
            let listed_rev_dbl = listed_rev
                .iter()
                .find(|s| s.path == "HardHero.pdf.pdf")
                .unwrap();
            assert!(!listed_rev_dbl.has_state_sidecar);
            assert_eq!(listed_rev_dbl.character_name, None);
        }

        // 8. Primary-owned-by-another-sheet falls back to valid legacy sidecar in listing:
        //    `Chain.pdf.pdf` owns `Chain.pdf.state.json` (legacy), while `Chain.pdf.pdf.pdf`
        //    owns `Chain.pdf.pdf.state.json` (which is also `Chain.pdf.pdf`'s primary path).
        {
            store
                .upload_sheet("Chain.pdf.pdf", &tpl_bytes, false)
                .unwrap();
            store
                .upload_sheet("Chain.pdf.pdf.pdf", &tpl_bytes, false)
                .unwrap();
            let chain_legacy_sc = dir.join("Chain.pdf.state.json");
            let chain_triple_sc = dir.join("Chain.pdf.pdf.state.json");
            fs::write(
                &chain_legacy_sc,
                serde_json::to_vec_pretty(&json!({
                    "pdfFileName": "Chain.pdf.pdf",
                    "pdfSha256": tpl.sha256,
                    "character": { "name": "Chain Legacy Owner", "level": "9" }
                }))
                .unwrap(),
            )
            .unwrap();
            fs::write(
                &chain_triple_sc,
                serde_json::to_vec_pretty(&json!({
                    "pdfFileName": "Chain.pdf.pdf.pdf",
                    "pdfSha256": tpl.sha256,
                    "character": { "name": "Chain Triple Owner", "level": "14" }
                }))
                .unwrap(),
            )
            .unwrap();
            let listed_chain = store.list_sheets().unwrap();
            let dbl = listed_chain
                .iter()
                .find(|s| s.path == "Chain.pdf.pdf")
                .unwrap();
            assert!(
                dbl.has_state_sidecar,
                "Chain.pdf.pdf must fall back to its valid legacy sidecar when its primary belongs to Chain.pdf.pdf.pdf"
            );
            assert_eq!(dbl.character_name.as_deref(), Some("Chain Legacy Owner"));
            assert_eq!(dbl.level.as_deref(), Some("9"));
            let triple = listed_chain
                .iter()
                .find(|s| s.path == "Chain.pdf.pdf.pdf")
                .unwrap();
            assert!(triple.has_state_sidecar);
            assert_eq!(triple.character_name.as_deref(), Some("Chain Triple Owner"));
            assert_eq!(triple.level.as_deref(), Some("14"));
        }

        // 9. Resolved template directory classification (guards against directory aliases
        //    like Windows 8.3 short names or Linux ext4 casefold `templateſ`, while keeping
        //    ordinary character subdirectories usable and failing closed on identity error).
        {
            // Ordinary subdirectory remains usable for creation and is not classified as template.
            fs::create_dir_all(dir.join("campaigns")).unwrap();
            assert!(!store
                .is_template_resolved_path("campaigns/Bryn.pdf")
                .unwrap());
            let bryn = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "campaigns/Bryn")
                .unwrap();
            assert_eq!(bryn.path, "campaigns/Bryn.pdf");
            assert!(!bryn.is_template);

            // Indeterminate top-level directory identity fails closed.
            let camp_guard = fail_file_identity_for_path(canon_dir.join("campaigns"));
            assert!(store
                .is_template_resolved_path("campaigns/Bryn.pdf")
                .is_err());
            drop(camp_guard);

            // When `templates/` identity lookup fails, catalog listing keeps known-classified
            // entries (root-level characters and explicit `templates/` entries) while omitting
            // uncertain subdirectories, and per-request template guards stay fail-closed.
            let root_hero = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "RootHero")
                .unwrap();
            assert_eq!(root_hero.path, "RootHero.pdf");
            assert!(!root_hero.is_template);

            let tpl_id_guard = fail_file_identity_for_path(canon_dir.join("templates"));
            let degraded = store.list_sheets().unwrap();
            assert!(
                degraded
                    .iter()
                    .any(|s| s.path == "RootHero.pdf" && !s.is_template),
                "root character sheet must remain visible in degraded listing: {degraded:?}"
            );
            assert!(
                degraded
                    .iter()
                    .any(|s| s.path == "templates/MPMB-2024-Blank.pdf" && s.is_template),
                "explicit templates/ sheet must remain visible in degraded listing: {degraded:?}"
            );
            assert!(
                !degraded.iter().any(|s| s.path == "campaigns/Bryn.pdf"),
                "uncertain top-level directory must be skipped when templates/ identity fails: {degraded:?}"
            );
            assert!(
                store
                    .is_template_resolved_path("campaigns/Bryn.pdf")
                    .is_err(),
                "per-request template classification must remain fail-closed"
            );
            assert!(
                store
                    .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "campaigns/Bryn2")
                    .is_err(),
                "per-request template creation into uncertain top-level dir must remain fail-closed"
            );
            drop(tpl_id_guard);

            // Non-regular primary sidecar path (directory) is rejected BEFORE publishing
            // in the shared create-only path even when no startup edits occur.
            fs::create_dir_all(dir.join("NonRegSc.pdf.state.json")).unwrap();
            let nonreg_err = store
                .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "NonRegSc")
                .unwrap_err();
            assert!(
                format!("{nonreg_err:#}").contains("not a regular file"),
                "create-only with nonregular primary sidecar path must fail: {nonreg_err:#}"
            );
            assert!(!dir.join("NonRegSc.pdf").exists());
            let nonreg_pub_err = store
                .publish_new_sheet_bytes("NonRegSc.pdf", &tpl_bytes)
                .unwrap_err();
            assert!(
                format!("{nonreg_pub_err:#}").contains("not a regular file"),
                "publish_new_sheet_bytes with nonregular primary sidecar path must fail: {nonreg_pub_err:#}"
            );
            assert!(!dir.join("NonRegSc.pdf").exists());

            // Creating or uploading under a directory named `*.state.json` (including Unicode
            // casefold equivalents like `.\u{017f}tate.json` or `.\u{fb06}ate.json`) must be
            // rejected so a character cannot create a directory at another character's sidecar path.
            for reserved_dir in [
                "RootHero.pdf.state.json",
                "RootHero.pdf.\u{017f}tate.json",
                "RootHero.pdf.\u{fb06}ate.json",
                "RootHero.pdf.sta\u{200b}te.json",
                "RootHero.pdf.sta\u{00ad}te.json",
            ] {
                let reserved_dir_err = store
                    .create_sheet_from_template(
                        "templates/MPMB-2024-Blank.pdf",
                        &format!("{reserved_dir}/Other"),
                    )
                    .unwrap_err();
                assert!(
                    format!("{reserved_dir_err:#}").contains(".state.json"),
                    "create under reserved directory {reserved_dir} must fail: {reserved_dir_err:#}"
                );
                assert!(!dir.join(reserved_dir).exists());
                let reserved_up_err = store
                    .upload_sheet(&format!("{reserved_dir}/Other.pdf"), &tpl_bytes, false)
                    .unwrap_err();
                assert!(
                    format!("{reserved_up_err:#}").contains(".state.json"),
                    "upload under reserved directory {reserved_dir} must fail: {reserved_up_err:#}"
                );
                assert!(!dir.join(reserved_dir).exists());
            }

            // Pre-existing characters under a legacy `*.state.json/` directory must remain
            // discoverable, readable, and saveable even though new creates/uploads under
            // reserved `.state.json` directories are blocked.
            fs::create_dir_all(dir.join("Notes.state.json")).unwrap();
            fs::write(dir.join("Notes.state.json/LegacyHero.pdf"), &tpl_bytes).unwrap();
            let listed_legacy_dir = store.list_sheets().unwrap();
            assert!(
                listed_legacy_dir
                    .iter()
                    .any(|s| s.path == "Notes.state.json/LegacyHero.pdf" && !s.is_template),
                "existing character under Notes.state.json/ must remain listed: {listed_legacy_dir:?}"
            );
            let (_, _, read_legacy_bytes, read_legacy_sha) = store
                .read_sheet_bytes("Notes.state.json/LegacyHero.pdf")
                .unwrap();
            assert_eq!(read_legacy_bytes, tpl_bytes);
            assert!(matches!(
                store
                    .save_sheet_atomic(
                        "Notes.state.json/LegacyHero.pdf",
                        &tpl_bytes,
                        Some(&read_legacy_sha),
                        Some(&json!({ "character": { "name": "Legacy Dir Hero", "level": "3" } })),
                        false,
                    )
                    .unwrap(),
                SaveResult::Saved { .. }
            ));
            let _ = fs::remove_dir_all(dir.join("Notes.state.json"));

            // On Linux casefold filesystems where `templateſ` (U+017F) resolves to `templates`,
            // verify both direct-open classification and create-to-missing-file are blocked,
            // and verify NFC/NFD normalization with a hard-linked sibling (`Backup.pdf`).
            #[cfg(unix)]
            {
                let long_s_tpl = dir.join("template\u{017f}");
                if matches!(
                    (file_identity(&long_s_tpl), file_identity(&dir.join("templates"))),
                    (Ok(a), Ok(b)) if a == b
                ) {
                    assert!(store
                        .is_template_resolved_path("template\u{017f}/MPMB-2024-Blank.pdf")
                        .unwrap());
                    let err_create = store
                        .create_sheet_from_template(
                            "templates/MPMB-2024-Blank.pdf",
                            "template\u{017f}/AliasEscape",
                        )
                        .unwrap_err();
                    assert!(format!("{err_create:#}").contains("inside templates/"));
                    assert!(!dir.join("templates/AliasEscape.pdf").exists());
                    assert_eq!(
                        fs::read(dir.join("templates/MPMB-2024-Blank.pdf")).unwrap(),
                        tpl_bytes
                    );

                    // Reverse creation order: when `templateſ/` (U+017F) is created FIRST on a
                    // casefold mount (so `read_dir(root)` yields `"templateſ"` rather than
                    // `"templates"`), uploading `templates/ReverseBlank.pdf` and probing
                    // `templateſ/ReverseBlank.pdf` must still classify it as a template and
                    // reject creates into `templateſ/`.
                    let rev_dir = std::env::temp_dir().join(format!(
                        "mpmb-storage-rev-casefold-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_nanos()
                    ));
                    fs::create_dir_all(rev_dir.join("template\u{017f}")).unwrap();
                    let rev_store = SheetStore::open(StoreConfig {
                        root: rev_dir.clone(),
                        git: None,
                    })
                    .unwrap();
                    let rev_tpl = rev_store
                        .upload_sheet("templates/ReverseBlank.pdf", &tpl_bytes, false)
                        .unwrap();
                    assert!(rev_tpl.is_template);
                    let rev_listed = rev_store.list_sheets().unwrap();
                    let rev_entry = rev_listed
                        .iter()
                        .find(|s| s.path.ends_with("/ReverseBlank.pdf"))
                        .expect("reverse casefold template must appear in catalog");
                    assert!(
                        rev_entry.is_template,
                        "template under pre-existing templateſ/ must be classified as template: {rev_entry:?}"
                    );
                    assert!(rev_store
                        .is_template_resolved_path("template\u{017f}/ReverseBlank.pdf")
                        .unwrap());
                    let rev_create_err = rev_store
                        .create_sheet_from_template(
                            "templates/ReverseBlank.pdf",
                            "template\u{017f}/ReverseEscape",
                        )
                        .unwrap_err();
                    assert!(format!("{rev_create_err:#}").contains("inside templates/"));
                    assert!(!rev_dir.join("template\u{017f}/ReverseEscape.pdf").exists());
                    let _ = fs::remove_dir_all(&rev_dir);

                    // Casefold NFC/NFD + hard-linked sibling (`Élodie.pdf` + `Backup.pdf`):
                    // saving via decomposed NFD stamps the actual on-disk NFC entry name,
                    // an existing NFD-stamped sidecar still resolves to NFC `Élodie.pdf`,
                    // and `Backup.pdf` is still rejected as a distinct directory entry.
                    let nfc_name = "\u{00c9}lodie.pdf";
                    let nfd_name = "E\u{0301}lodie.pdf";
                    store.upload_sheet(nfc_name, &tpl_bytes, false).unwrap();
                    fs::hard_link(dir.join(nfc_name), dir.join("Backup.pdf")).unwrap();
                    store
                        .write_sidecar_atomic(
                            nfd_name,
                            &tpl.sha256,
                            &json!({ "character": { "name": "Casefold NFC Hero", "level": "11" } }),
                        )
                        .unwrap();
                    let stamped_raw: Value = serde_json::from_slice(
                        &fs::read(dir.join(format!("{nfc_name}.state.json"))).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        stamped_raw["pdfFileName"].as_str(),
                        Some(nfc_name),
                        "sidecar saved via NFD spelling must stamp actual on-disk NFC entry name"
                    );
                    // Even when an external sidecar carries the NFD spelling directly AND
                    // is hard-linked at `Backup.pdf.state.json` (giving `Backup.pdf` a real
                    // primary sidecar candidate with matching PDF hash and FileId), Library
                    // must attribute it ONLY to `Élodie.pdf` and reject `Backup.pdf`.
                    let nfd_sc_bytes = serde_json::to_vec_pretty(&json!({
                        "pdfFileName": nfd_name,
                        "pdfSha256": tpl.sha256,
                        "character": { "name": "External NFD Stamp", "level": "16" }
                    }))
                    .unwrap();
                    let nfc_sc_path = dir.join(format!("{nfc_name}.state.json"));
                    fs::write(&nfc_sc_path, &nfd_sc_bytes).unwrap();
                    fs::hard_link(&nfc_sc_path, dir.join("Backup.pdf.state.json")).unwrap();
                    let listed_cf = store.list_sheets().unwrap();
                    let listed_elodie = listed_cf.iter().find(|s| s.path == nfc_name).unwrap();
                    assert!(listed_elodie.has_state_sidecar);
                    assert_eq!(
                        listed_elodie.character_name.as_deref(),
                        Some("External NFD Stamp")
                    );
                    assert_eq!(listed_elodie.level.as_deref(), Some("16"));
                    let listed_backup = listed_cf.iter().find(|s| s.path == "Backup.pdf").unwrap();
                    assert!(!listed_backup.has_state_sidecar);
                    assert_eq!(listed_backup.character_name, None);
                }
            }

            // On Windows, if the volume assigns an 8.3 short alias to `templates`, verify
            // both direct-open classification and create-to-missing-file under that alias are blocked.
            #[cfg(windows)]
            {
                use std::os::windows::ffi::{OsStrExt, OsStringExt};
                #[link(name = "kernel32")]
                extern "system" {
                    fn GetShortPathNameW(
                        lpsz_short_path: *const u16,
                        lpsz_long_path: *mut u16,
                        cch_buffer: u32,
                    ) -> u32;
                }
                let tpl_dir = dir.join("templates");
                let wide: Vec<u16> = tpl_dir
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let mut buf = vec![0u16; 512];
                let len =
                    unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
                if len > 0 && (len as usize) < buf.len() {
                    let short_path =
                        PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize]));
                    if let Some(short_name) = short_path.file_name().and_then(|s| s.to_str()) {
                        if !short_name.eq_ignore_ascii_case("templates") {
                            let existing_alias = format!("{short_name}/MPMB-2024-Blank.pdf");
                            let new_alias = format!("{short_name}/AliasEscape");
                            assert!(
                                store.is_template_resolved_path(&existing_alias).unwrap(),
                                "Windows 8.3 alias {existing_alias} must classify as template"
                            );
                            let err_create = store
                                .create_sheet_from_template(
                                    "templates/MPMB-2024-Blank.pdf",
                                    &new_alias,
                                )
                                .unwrap_err();
                            assert!(
                                format!("{err_create:#}").contains("inside templates/"),
                                "Windows 8.3 alias destination {new_alias} must be rejected: {err_create:#}"
                            );
                            assert!(!dir.join("templates/AliasEscape.pdf").exists());
                            assert_eq!(
                                fs::read(dir.join("templates/MPMB-2024-Blank.pdf")).unwrap(),
                                tpl_bytes
                            );
                        }
                    }
                }
            }
        }

        // Indeterminate file identity on an existing sidecar must fail closed.
        let indet_sc = dir.join("IndetHero.pdf.state.json");
        let indet_bytes = serde_json::to_vec_pretty(&json!({
            "pdfSha256": tpl.sha256,
            "character": { "name": "Indeterminate Owner" }
        }))
        .unwrap();
        fs::write(&indet_sc, &indet_bytes).unwrap();
        let indet_guard = fail_file_identity_for_path(canon_dir.join("IndetHero.pdf.state.json"));
        let indet_err = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "IndetHero")
            .unwrap_err();
        assert!(
            format!("{indet_err:#}").contains("failed to determine file identity"),
            "indeterminate sidecar identity must fail closed: {indet_err:#}"
        );
        assert!(!dir.join("IndetHero.pdf").exists());
        assert_eq!(fs::read(&indet_sc).unwrap(), indet_bytes);
        drop(indet_guard);
        let indet_ok = store
            .create_sheet_from_template("templates/MPMB-2024-Blank.pdf", "IndetHero")
            .unwrap();
        assert_eq!(indet_ok.path, "IndetHero.pdf");
        assert!(!indet_ok.has_state_sidecar);
        assert!(!indet_sc.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// Probes the actual maximum single-component filename length supported in `dir`
    /// (between 32 and 512 bytes) by checking where creation transitions from `Ok` to
    /// `InvalidFilename`. Returns `None` if no component limit is observed in that range.
    fn probe_max_filename_len(dir: &Path) -> Option<usize> {
        let can_create = |len: usize| -> Result<bool, std::io::ErrorKind> {
            let p = dir.join("p".repeat(len));
            match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(_) => {
                    let _ = fs::remove_file(&p);
                    Ok(true)
                }
                Err(err) if err.kind() == std::io::ErrorKind::InvalidFilename => Ok(false),
                Err(err) => Err(err.kind()),
            }
        };
        if !matches!(can_create(32), Ok(true)) {
            return None;
        }
        let mut lo = 32usize;
        let mut hi = 512usize;
        if matches!(can_create(hi), Ok(true)) {
            return None;
        }
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            match can_create(mid) {
                Ok(true) => lo = mid,
                Ok(false) => hi = mid,
                Err(_) => return None,
            }
        }
        Some(lo)
    }

    #[test]
    fn long_sibling_pdf_does_not_block_saving_ordinary_sheet_or_skip_legacy_candidate() {
        let dir = temp_dir("long-sibling-sidecar-scan");
        let store = SheetStore::open(StoreConfig {
            root: dir.clone(),
            git: None,
        })
        .unwrap();
        let canon_dir = fs::canonicalize(&dir).unwrap();
        let pdf_v1 = valid_test_pdf("OrdinaryV1");
        let pdf_v2 = valid_test_pdf("OrdinaryV2");

        // 0. Always verify independently that non-InvalidFilename identity errors on a
        //    valid short sibling candidate fail closed, regardless of filesystem name limits.
        let ordinary_first = store
            .save_sheet_atomic(
                "Ordinary.pdf",
                &pdf_v1,
                None,
                Some(&json!({ "character": { "name": "Ordinary", "level": "1" } })),
                false,
            )
            .unwrap();
        let first_sha = match ordinary_first {
            SaveResult::Saved { sha256, .. } => sha256,
            other => panic!("expected first save to succeed, got {other:?}"),
        };
        let short_sibling = canon_dir.join("ShortSibling.pdf");
        fs::write(&short_sibling, &pdf_v1).unwrap();
        let short_sibling_sc = SheetStore::sidecar_path_for(&short_sibling);
        let fail_guard = fail_file_identity_for_path(short_sibling_sc);
        let err = sidecar_claimed_by_other_pdf(
            &canon_dir.join("Ordinary.pdf"),
            &canon_dir.join("Ordinary.pdf.state.json"),
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("failed to determine file identity of candidate sidecar"),
            "non-InvalidFilename identity error must still propagate: {err:#}"
        );
        drop(fail_guard);

        // 1. Capability-driven overlong-basename checks adapted to the temp filesystem's
        //    actual component limit (e.g. 255 on ext4/tmpfs/NTFS, 143 on eCryptfs).
        if let Some(max_name) = probe_max_filename_len(&canon_dir) {
            if max_name >= 32 {
                // Primary (+11 bytes `.state.json`) and legacy (+7 bytes replacing `.pdf` with `.state.json`)
                // both exceed `max_name` for a sibling PDF of length `max_name - 5`.
                let both_over_len = max_name - 5;
                let long_both = format!("{}.pdf", "a".repeat(both_over_len - 4));
                assert_eq!(long_both.len(), both_over_len);
                fs::write(canon_dir.join(&long_both), &pdf_v1).unwrap();

                // Second save exercises `ensure_primary_sidecar_writable_for` ->
                // `sidecar_claimed_by_other_pdf` now that `Ordinary.pdf.state.json` exists.
                let second = store
                    .save_sheet_atomic(
                        "Ordinary.pdf",
                        &pdf_v2,
                        Some(&first_sha),
                        Some(&json!({ "character": { "name": "Ordinary", "level": "2" } })),
                        false,
                    )
                    .unwrap();
                assert!(
                    matches!(second, SaveResult::Saved { .. }),
                    "second save with existing sidecar must not fail due to long sibling PDF: {second:?}"
                );
                let sc_text =
                    fs::read_to_string(canon_dir.join("Ordinary.pdf.state.json")).unwrap();
                assert!(sc_text.contains("\"level\": \"2\""));

                // Primary candidate (`max_name + 1`) is impossible while legacy candidate
                // (`max_name - 3`) is valid on disk and MUST still be checked.
                let split_len = max_name - 10;
                let long_split = format!("{}.pdf", "b".repeat(split_len - 4));
                assert_eq!(long_split.len(), split_len);
                let long_split_path = canon_dir.join(&long_split);
                fs::write(&long_split_path, &pdf_v1).unwrap();
                let long_split_legacy_sc = SheetStore::legacy_sidecar_path_for(&long_split_path);
                assert_eq!(
                    long_split_legacy_sc
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .len(),
                    max_name - 3
                );
                fs::write(&long_split_legacy_sc, br#"{"character":{"name":"Split"}}"#).unwrap();
                let shared_pdf = canon_dir.join("SharedLegacy.pdf");
                fs::write(&shared_pdf, &pdf_v1).unwrap();
                let shared_sc = SheetStore::sidecar_path_for(&shared_pdf);
                fs::hard_link(&long_split_legacy_sc, &shared_sc).unwrap();
                assert!(
                    sidecar_claimed_by_other_pdf(&shared_pdf, &shared_sc).unwrap(),
                    "legacy candidate must still be checked when primary candidate exceeds component limit"
                );
            }
        }

        // 2. Linux full-path ENAMETOOLONG (> PATH_MAX = 4096) with a valid short basename
        //    must NOT be misclassified as absent: parent-relative lookup still detects the claim.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            use std::os::unix::io::AsRawFd;

            let mut deep = canon_dir.clone();
            while deep.as_os_str().as_bytes().len() < 3950 {
                deep = deep.join("d".repeat(120));
                fs::create_dir(&deep).unwrap();
            }
            let target_len = 4092usize.saturating_sub(deep.as_os_str().as_bytes().len() + 1);
            if (20..=200).contains(&target_len) {
                let sib_name = format!("{}.pdf", "s".repeat(target_len - 4));
                let sib_pdf = deep.join(&sib_name);
                let sib_sc = SheetStore::sidecar_path_for(&sib_pdf);
                assert!(
                    sib_pdf.as_os_str().as_bytes().len() < 4096,
                    "sibling PDF path should fit under PATH_MAX"
                );
                assert!(
                    sib_sc.as_os_str().as_bytes().len() > 4096,
                    "derived sibling sidecar full path must exceed PATH_MAX"
                );
                assert_eq!(
                    fs::symlink_metadata(&sib_sc).unwrap_err().kind(),
                    std::io::ErrorKind::InvalidFilename,
                    "full-path lstat past PATH_MAX should report InvalidFilename"
                );
                fs::write(&sib_pdf, &pdf_v1).unwrap();
                let a_pdf = deep.join("A.pdf");
                let a_sc = SheetStore::sidecar_path_for(&a_pdf);
                fs::write(&a_pdf, &pdf_v1).unwrap();
                fs::write(&a_sc, br#"{"character":{"name":"DeepSibling"}}"#).unwrap();
                let dir_fd = fs::File::open(&deep).unwrap();
                let fd_dir = PathBuf::from(format!("/proc/self/fd/{}", dir_fd.as_raw_fd()));
                let sib_sc_rel = fd_dir.join(sib_sc.file_name().unwrap());
                fs::hard_link(&a_sc, &sib_sc_rel).unwrap();
                assert!(
                    sidecar_claimed_by_other_pdf(&a_pdf, &a_sc).unwrap(),
                    "valid basename whose full path exceeds PATH_MAX must still be detected via parent-relative lookup"
                );
            }
        }

        let _ = fs::remove_dir_all(&canon_dir);
    }
}
