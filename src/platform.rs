//! Cross-platform desktop integration helpers (file pickers, URL/file opening).
//! Linux/Unix preserves the exact `zenity` / `xdg-open` behavior tested by the
//! GTK/AT-SPI desktop suites, falling back to `kdialog` when `zenity` is absent;
//! Windows uses native WinForms dialogs via PowerShell STA with explicit UTF-8
//! output encoding and `cmd /C start`.
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

#[cfg(any(test, target_os = "windows"))]
fn ps_escape(text: &str) -> String {
    text.replace('\'', "''")
}

#[cfg(any(test, target_os = "windows"))]
fn windows_filter_string(label: &str, patterns: &[&str], include_all_files: bool) -> String {
    let joined = patterns.join(";");
    let base = format!("{label} ({joined})|{joined}");
    if include_all_files {
        format!("{base}|All files (*.*)|*.*")
    } else {
        base
    }
}

#[cfg(any(test, target_os = "windows"))]
fn windows_open_script(
    title: &str,
    filter_label: &str,
    patterns: &[&str],
    start_dir: Option<&Path>,
    include_all_files: bool,
) -> String {
    let filter = windows_filter_string(filter_label, patterns, include_all_files);
    let init_dir = start_dir
        .map(|d| {
            format!(
                "$d.InitialDirectory = '{}';",
                ps_escape(&d.to_string_lossy())
            )
        })
        .unwrap_or_default();
    format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
         Add-Type -AssemblyName System.Windows.Forms; \
         $d = New-Object System.Windows.Forms.OpenFileDialog; \
         $d.Title = '{}'; \
         $d.Filter = '{}'; \
         {} \
         if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
             [Console]::Out.Write($d.FileName) \
         }}",
        ps_escape(title),
        ps_escape(&filter),
        init_dir
    )
}

#[cfg(any(test, target_os = "windows"))]
fn windows_save_script(
    title: &str,
    filter_label: Option<(&str, &[&str])>,
    initial_path: Option<&str>,
) -> String {
    let filter_stmt = filter_label
        .map(|(label, patterns)| {
            let f = windows_filter_string(label, patterns, true);
            format!("$d.Filter = '{}';", ps_escape(&f))
        })
        .unwrap_or_default();
    let file_stmt = initial_path
        .map(|p| format!("$d.FileName = '{}';", ps_escape(p)))
        .unwrap_or_default();
    format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
         Add-Type -AssemblyName System.Windows.Forms; \
         $d = New-Object System.Windows.Forms.SaveFileDialog; \
         $d.Title = '{}'; \
         {} {} \
         if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
             [Console]::Out.Write($d.FileName) \
         }}",
        ps_escape(title),
        filter_stmt,
        file_stmt
    )
}

#[cfg(not(target_os = "windows"))]
fn prefer_kdialog() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .is_some_and(|v| v.to_ascii_uppercase().contains("KDE"))
}

pub fn open_file_dialog(
    title: &str,
    filter_label: &str,
    patterns: &[&str],
    start_dir: Option<&Path>,
    include_all_files: bool,
) -> Result<Option<PathBuf>> {
    #[cfg(not(target_os = "windows"))]
    {
        let run_kdialog = || {
            let mut kd = std::process::Command::new("kdialog");
            kd.arg("--getopenfilename")
                .arg(
                    start_dir
                        .map(|d| d.to_string_lossy().into_owned())
                        .unwrap_or_else(|| ".".to_owned()),
                )
                .arg(format!("{filter_label} ({})", patterns.join(" ")))
                .arg("--title")
                .arg(title);
            kd.output()
        };
        let run_zenity = || {
            let mut cmd = std::process::Command::new("zenity");
            cmd.arg("--file-selection")
                .arg(format!("--title={title}"))
                .arg(format!(
                    "--file-filter={filter_label} | {}",
                    patterns.join(" ")
                ));
            if include_all_files {
                cmd.arg("--file-filter=All files | *");
            }
            if let Some(dir) = start_dir {
                cmd.arg(format!("--filename={}/", dir.display()));
            }
            cmd.output()
        };
        let output =
            if prefer_kdialog() {
                match run_kdialog() {
                    Ok(out) => out,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => run_zenity()
                        .context("open native file picker (install kdialog or zenity)")?,
                    Err(err) => return Err(err).context("open native file picker"),
                }
            } else {
                match run_zenity() {
                    Ok(out) => out,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => run_kdialog()
                        .context("open native file picker (install zenity or kdialog)")?,
                    Err(err) => return Err(err).context("open native file picker"),
                }
            };
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        if !output.status.success() {
            bail!(
                "Native file picker failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let text = String::from_utf8(output.stdout)?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(text)))
        }
    }
    #[cfg(target_os = "windows")]
    {
        let script =
            windows_open_script(title, filter_label, patterns, start_dir, include_all_files);
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .output()
            .context("open Windows file picker")?;
        if !output.status.success() {
            bail!(
                "Windows file picker failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let text = String::from_utf8(output.stdout)?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(text)))
        }
    }
}

pub fn save_file_dialog(
    title: &str,
    filter_label: Option<(&str, &[&str])>,
    initial_path: Option<&str>,
) -> Result<Option<PathBuf>> {
    #[cfg(not(target_os = "windows"))]
    {
        let run_kdialog = || {
            let mut kd = std::process::Command::new("kdialog");
            kd.arg("--getsavefilename")
                .arg(initial_path.unwrap_or("mpmb-character.pdf"));
            if let Some((label, patterns)) = filter_label {
                kd.arg(format!("{label} ({})", patterns.join(" ")));
            }
            kd.arg("--title").arg(title);
            kd.output()
        };
        let run_zenity = || {
            let mut cmd = std::process::Command::new("zenity");
            cmd.args(["--file-selection", "--save"])
                .arg(format!("--title={title}"));
            if let Some((label, patterns)) = filter_label {
                cmd.arg(format!("--file-filter={label} | {}", patterns.join(" ")));
            }
            if let Some(path) = initial_path {
                cmd.arg(format!("--filename={path}"));
            }
            cmd.output()
        };
        let output =
            if prefer_kdialog() {
                match run_kdialog() {
                    Ok(out) => out,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => run_zenity()
                        .context("open native save dialog (install kdialog or zenity)")?,
                    Err(err) => return Err(err).context("open native save dialog"),
                }
            } else {
                match run_zenity() {
                    Ok(out) => out,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => run_kdialog()
                        .context("open native save dialog (install zenity or kdialog)")?,
                    Err(err) => return Err(err).context("open native save dialog"),
                }
            };
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        if !output.status.success() {
            bail!(
                "Native save dialog failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let text = String::from_utf8(output.stdout)?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(text)))
        }
    }
    #[cfg(target_os = "windows")]
    {
        let script = windows_save_script(title, filter_label, initial_path);
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .output()
            .context("open Windows save dialog")?;
        if !output.status.success() {
            bail!(
                "Windows save dialog failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let text = String::from_utf8(output.stdout)?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(text)))
        }
    }
}

#[cfg(any(test, target_os = "windows"))]
fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn shell_execute_open(target: &str) -> Result<()> {
    use std::ffi::c_void;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
    if target.contains('\0') {
        bail!("Target contains interior NUL byte");
    }
    let verb = wide_nul("open");
    let file = wide_nul(target);
    // SW_SHOWNORMAL = 1; Win32 ShellExecuteW returns > 32 on success without invoking cmd.exe.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if rc <= 32 {
        bail!("Windows ShellExecuteW failed with code {rc}");
    }
    Ok(())
}

pub fn open_url_detached(url: &str) -> Result<()> {
    #[cfg(not(target_os = "windows"))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("launch URL with xdg-open")?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        shell_execute_open(url).context("launch URL with Windows ShellExecuteW")
    }
}

pub fn open_file_blocking(path: &Path) -> Result<bool> {
    #[cfg(not(target_os = "windows"))]
    {
        Ok(std::process::Command::new("xdg-open")
            .arg(path)
            .status()?
            .success())
    }
    #[cfg(target_os = "windows")]
    {
        shell_execute_open(&path.to_string_lossy())?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_filter_utf8_scripts_and_wide_nul_preserve_metacharacters_and_unicode() {
        assert_eq!(
            windows_filter_string("XFDF", &["*.xfdf", "*.xml"], false),
            "XFDF (*.xfdf;*.xml)|*.xfdf;*.xml"
        );
        assert_eq!(
            windows_filter_string("PDF", &["*.pdf"], true),
            "PDF (*.pdf)|*.pdf|All files (*.*)|*.*"
        );
        let open = windows_open_script(
            "Open MPMB's Sheet",
            "PDF",
            &["*.pdf"],
            Some(Path::new("C:\\Users\\Élodie's Sheets")),
            false,
        );
        assert!(open.starts_with("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8;"));
        assert!(open.contains("Open MPMB''s Sheet"));
        assert!(open.contains("Élodie''s Sheets"));

        let save = windows_save_script(
            "Save Copy",
            Some(("PDF", &["*.pdf"])),
            Some("C:\\Users\\Ω\\sheet's.pdf"),
        );
        assert!(save.starts_with("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8;"));
        assert!(save.contains("sheet''s.pdf"));

        let url = "https://example.com/sheet?a=1&b=2&name=Élodie";
        let wide = wide_nul(url);
        assert_eq!(wide.last().copied(), Some(0));
        assert_eq!(String::from_utf16(&wide[..wide.len() - 1]).unwrap(), url);
    }
}
