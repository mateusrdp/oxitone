//! The XDG autostart entry (`$XDG_CONFIG_HOME/autostart/<app id>.desktop`),
//! which starts OxiTone hidden at login.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use oxitone_core::store::write_atomic;

use crate::APP_ID;

/// Used when the executable's path cannot be written into the entry.
const FALLBACK_EXEC: &str = "oxitone";

pub struct Autostart {
    path: PathBuf,
    exec: String,
}

impl Autostart {
    /// The entry under `config_dir` for the executable at `exe`.
    pub fn new(config_dir: &Path, exe: Option<&Path>) -> Self {
        let exec = exe
            .and_then(Path::to_str)
            .and_then(exec_arg)
            .unwrap_or_else(|| FALLBACK_EXEC.to_owned());
        Autostart {
            path: config_dir
                .join("autostart")
                .join(format!("{APP_ID}.desktop")),
            exec,
        }
    }

    /// Whether the session starts OxiTone at login: the entry exists and is
    /// not switched off by `Hidden=true` (the XDG way) or
    /// `X-GNOME-Autostart-enabled=false`, which other tools may have written.
    pub fn is_enabled(&self) -> bool {
        match fs::read_to_string(&self.path) {
            Ok(entry) => !entry
                .lines()
                .map(str::trim)
                .any(|line| line == "Hidden=true" || line == "X-GNOME-Autostart-enabled=false"),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("cannot read {}: {e}", self.path.display());
                }
                false
            }
        }
    }

    /// Writes or removes the entry. Both are atomic: the session sees the
    /// old entry, the new one, or none, never a partial file.
    pub fn set_enabled(&self, enabled: bool) -> io::Result<()> {
        if enabled {
            return write_atomic(&self.path, self.entry().as_bytes());
        }
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn entry(&self) -> String {
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=OxiTone\n\
             Comment=Equalizer for PipeWire, started hidden in the tray\n\
             Exec={} --hidden\n\
             Icon={APP_ID}\n\
             Terminal=false\n\
             StartupNotify=false\n",
            self.exec
        )
    }
}

/// The file that starts this program again: the executable, or the AppImage
/// it runs from. An AppImage runs the executable from a temporary mount
/// (`APPDIR`) and names its own file in `APPIMAGE`. Its runtime exports both
/// to every process it starts, including programs launched from an AppImage
/// terminal, so `APPIMAGE` counts only while the executable is inside `APPDIR`.
pub fn launcher(exe: PathBuf, appimage: Option<OsString>, appdir: Option<OsString>) -> PathBuf {
    let (Some(appimage), Some(appdir)) = (appimage, appdir) else {
        return exe;
    };
    let appdir = PathBuf::from(appdir);
    // The executable's path comes from /proc/self/exe, which is canonical.
    let appdir = fs::canonicalize(&appdir).unwrap_or(appdir);
    if exe.starts_with(&appdir) {
        PathBuf::from(appimage)
    } else {
        exe
    }
}

/// `arg` as one argument of a desktop entry's `Exec` key, or `None` if it
/// cannot be one. Reserved characters need double quotes, inside which `"`,
/// `` ` ``, `$` and `\` are escaped with a backslash; the key's value is then
/// escaped as a string, which doubles every backslash. `%` starts a field
/// code and is written `%%`.
fn exec_arg(arg: &str) -> Option<String> {
    const RESERVED: &[char] = &[
        ' ', '\t', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`',
    ];
    if arg.is_empty() || arg.chars().any(char::is_control) {
        return None;
    }
    let arg = arg.replace('%', "%%");
    if !arg.contains(RESERVED) {
        return Some(arg);
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '\\' => quoted.push_str(r"\\\\"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    Some(quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_exec_arguments() {
        assert_eq!(exec_arg("/usr/bin/oxitone").unwrap(), "/usr/bin/oxitone");
        assert_eq!(
            exec_arg("/opt/a b/oxitone").unwrap(),
            "\"/opt/a b/oxitone\""
        );
        assert_eq!(exec_arg("/opt/$x/ox").unwrap(), r#""/opt/\$x/ox""#);
        assert_eq!(exec_arg(r"/opt/a\b").unwrap(), r#""/opt/a\\\\b""#);
        assert_eq!(exec_arg("/opt/100%/ox").unwrap(), "/opt/100%%/ox");
        assert_eq!(exec_arg("/opt/a\nb"), None);
        assert_eq!(exec_arg(""), None);
    }

    #[test]
    fn launcher_is_the_appimage_only_from_inside_it() {
        let mount = std::env::temp_dir().join(format!("oxitone-mount-{}", std::process::id()));
        fs::create_dir_all(mount.join("usr/bin")).unwrap();
        let mount = fs::canonicalize(&mount).unwrap();
        let inside = mount.join("usr/bin/oxitone");
        let image = || Some(OsString::from("/home/u/Apps/OxiTone.AppImage"));
        let dir = || Some(OsString::from(&mount));

        assert_eq!(
            launcher(inside.clone(), image(), dir()),
            Path::new("/home/u/Apps/OxiTone.AppImage")
        );
        // Started from another AppImage, which exported its variables.
        let installed = PathBuf::from("/usr/bin/oxitone");
        assert_eq!(launcher(installed.clone(), image(), dir()), installed);
        assert_eq!(launcher(inside.clone(), None, None), inside);
        assert_eq!(launcher(inside.clone(), image(), None), inside);
        fs::remove_dir_all(&mount).unwrap();
    }

    #[test]
    fn writes_reads_and_removes_the_entry() {
        let dir = std::env::temp_dir().join(format!("oxitone-autostart-{}", std::process::id()));
        let autostart = Autostart::new(&dir, Some(Path::new("/usr/bin/oxitone")));
        assert!(!autostart.is_enabled());

        autostart.set_enabled(true).unwrap();
        assert!(autostart.is_enabled());
        let entry = fs::read_to_string(autostart.path()).unwrap();
        assert!(entry.contains("\nExec=/usr/bin/oxitone --hidden\n"));

        // Switched off by another tool.
        fs::write(autostart.path(), format!("{entry}Hidden=true\n")).unwrap();
        assert!(!autostart.is_enabled());

        autostart.set_enabled(false).unwrap();
        assert!(!autostart.path().exists());
        autostart.set_enabled(false).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
