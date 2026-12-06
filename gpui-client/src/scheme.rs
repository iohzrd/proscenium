//! Makes the app the desktop's handler for `proscenium://` links on Linux, as
//! tauri-plugin-deep-link's `register` does: a desktop entry in
//! `$XDG_DATA_HOME/applications` that starts the app with the link as its argument, made
//! the default application for `x-scheme-handler/proscenium` with `xdg-mime`. The
//! desktop then starts the app for a link, and `single_instance` hands the link to the
//! running app.

use crate::links::SCHEME;
use std::io;
use std::path::Path;
use std::process::Command;

/// The desktop entry's file name. It is not the app ID's, so that a desktop entry
/// installed with the app is not hidden by this one, which is not shown in menus.
const ENTRY: &str = "com.proscenium.gpui.handler.desktop";

/// Register the running executable (or the AppImage it runs from) as the handler.
pub fn register() -> io::Result<()> {
    let exe = match std::env::var_os("APPIMAGE") {
        Some(appimage) => appimage.into(),
        None => std::env::current_exe()?,
    };
    let applications = dirs::data_dir()
        .ok_or_else(|| io::Error::other("no data directory"))?
        .join("applications");
    if write_entry(&applications, &exe)? {
        update_desktop_database(&applications);
    }
    let mime_type = format!("x-scheme-handler/{SCHEME}");
    let current = Command::new("xdg-mime")
        .args(["query", "default", &mime_type])
        .output()?;
    if String::from_utf8_lossy(&current.stdout).trim() != ENTRY {
        let status = Command::new("xdg-mime")
            .args(["default", ENTRY, &mime_type])
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "xdg-mime default failed: {status}"
            )));
        }
    }
    Ok(())
}

/// Write the desktop entry for `exe` to `dir` unless it is there already. Returns
/// whether it was written.
fn write_entry(dir: &Path, exe: &Path) -> io::Result<bool> {
    let exe = exe
        .to_str()
        .ok_or_else(|| io::Error::other("the executable's path is not UTF-8"))?;
    let entry = desktop_entry(exe)
        .ok_or_else(|| io::Error::other("the executable's path has control characters"))?;
    let path = dir.join(ENTRY);
    if std::fs::read_to_string(&path).is_ok_and(|existing| existing == entry) {
        return Ok(false);
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(&path, entry)?;
    Ok(true)
}

/// The desktop entry that runs `exe` with a link (Desktop Entry Specification 1.5).
/// `None` if `exe` has control characters, which a string value cannot hold (§4).
fn desktop_entry(exe: &str) -> Option<String> {
    if exe.chars().any(char::is_control) {
        return None;
    }
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Exec={exec} %u\n\
         Terminal=false\n\
         MimeType=x-scheme-handler/{SCHEME};\n\
         NoDisplay=true\n",
        name = crate::APP_NAME,
        exec = exec_argument(exe),
    ))
}

/// `arg` as one argument of an `Exec` value: in double quotes, with `"`, `` ` ``, `$` and
/// `\` escaped by a backslash (§7, "The Exec key"), then with the backslashes escaped
/// again by the string escape rule (§4), which is applied before the quoting rule.
fn exec_argument(arg: &str) -> String {
    let mut quoted = String::from('"');
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\")
}

/// Refresh the cache of desktop entries' MIME types. Not every system has
/// `update-desktop-database`, and the cache only speeds up lookups.
fn update_desktop_database(dir: &Path) {
    match Command::new("update-desktop-database").arg(dir).status() {
        Ok(status) if !status.success() => {
            log::warn!("update-desktop-database failed: {status}")
        }
        Ok(_) => {}
        Err(e) => log::info!("not running update-desktop-database: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_arguments_are_quoted_and_escaped() {
        assert_eq!(exec_argument("/usr/bin/app"), r#""/usr/bin/app""#);
        // In the file: \\" for ", \\` for `, \\$ for $ and \\\\ for \.
        assert_eq!(
            exec_argument(r#"/a b/"c"`d`$e\f"#),
            r#""/a b/\\"c\\"\\`d\\`\\$e\\\\f""#
        );
    }

    #[test]
    fn the_desktop_entry_is_valid_and_written_once() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let exe = Path::new("/opt/Pro $cenium/bin/proscenium \"gpui\"");
        assert!(write_entry(dir.path(), exe).expect("written"));
        assert!(!write_entry(dir.path(), exe).expect("unchanged"));
        let path = dir.path().join(ENTRY);
        let entry = std::fs::read_to_string(&path).expect("entry");
        assert!(entry.contains(r#"Exec="/opt/Pro \\$cenium/bin/proscenium \\"gpui\\"" %u"#));
        assert!(entry.contains("MimeType=x-scheme-handler/proscenium;\n"));
        assert_eq!(desktop_entry("/bin/a\nb"), None);

        // desktop-file-validate only reads the file.
        match Command::new("desktop-file-validate").arg(&path).output() {
            Ok(output) => assert!(
                output.status.success() && output.stdout.is_empty(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            ),
            Err(e) => eprintln!("desktop-file-validate not run: {e}"),
        }
    }
}
