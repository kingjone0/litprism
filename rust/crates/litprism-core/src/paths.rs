//! Dual-root path resolution: read-only `BUNDLE_ROOT` vs writable `APP_ROOT`.
//!
//! Mirrors `src/litprism/config.py::resolve_roots` so frozen/packaged binaries
//! never write user data into temporary or read-only bundle directories.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roots {
    pub bundle_root: PathBuf,
    pub app_root: PathBuf,
}

impl Roots {
    /// Detect roots for the current process.
    pub fn detect() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let source_root = find_source_root(exe_dir.as_deref());
        let frozen = source_root.is_none();
        let litprism_home = std::env::var_os("LITPRISM_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let localappdata = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);

        resolve_roots(
            frozen,
            exe_dir.as_deref(),
            localappdata.as_deref(),
            home.as_deref(),
            litprism_home.as_deref(),
            source_root.as_deref(),
        )
    }

    /// Locate read-only `config/config.example.yaml`.
    pub fn example_config_path(&self) -> Option<PathBuf> {
        let candidates = [
            self.bundle_root.join("config").join("config.example.yaml"),
            self.app_root.join("config").join("config.example.yaml"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    /// Locate static frontend directory (`index.html`, `app.css`, `app.js`, ...).
    pub fn static_dir(&self) -> Option<PathBuf> {
        let candidates = [
            self.bundle_root
                .join("src")
                .join("litprism")
                .join("web")
                .join("static"),
            self.bundle_root.join("web").join("static"),
            self.bundle_root.join("static"),
            self.app_root
                .join("src")
                .join("litprism")
                .join("web")
                .join("static"),
        ];
        candidates
            .into_iter()
            .find(|p| p.join("index.html").is_file())
    }
}

/// Pure function matching Python `config.py::resolve_roots`.
///
/// Writable root precedence:
/// - non-frozen (dev/source): `LITPRISM_HOME` > `source_root`
/// - frozen (installed): `LITPRISM_HOME` > `%LOCALAPPDATA%\LitPrism` > `~/.litprism`
pub fn resolve_roots(
    frozen: bool,
    bundle_dir: Option<&Path>,
    localappdata: Option<&Path>,
    home: Option<&Path>,
    litprism_home: Option<&Path>,
    source_root: Option<&Path>,
) -> Roots {
    if !frozen {
        let root = source_root
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let app = litprism_home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.clone());
        return Roots {
            bundle_root: root,
            app_root: app,
        };
    }

    let bundle = bundle_dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let app = if let Some(override_dir) = litprism_home {
        override_dir.to_path_buf()
    } else if let Some(la) = localappdata {
        la.join("LitPrism")
    } else if let Some(h) = home {
        h.join(".litprism")
    } else {
        PathBuf::from(".litprism")
    };
    Roots {
        bundle_root: bundle,
        app_root: app,
    }
}

/// Walk up from CWD and executable directory to find a LitPrism source repository root.
fn find_source_root(exe_dir: Option<&Path>) -> Option<PathBuf> {
    let mut starts = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    if let Some(dir) = exe_dir {
        starts.push(dir.to_path_buf());
    }
    for start in starts {
        let mut cur = Some(start.as_path());
        while let Some(dir) = cur {
            if dir.join("src").join("litprism").join("web").join("static").join("index.html").is_file()
                && dir.join("config").join("config.example.yaml").is_file()
            {
                return Some(dir.to_path_buf());
            }
            cur = dir.parent();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dev_roots_default_and_override() {
        let src = PathBuf::from("E:/repo");
        let r = resolve_roots(false, None, None, None, None, Some(&src));
        assert_eq!(r.bundle_root, src);
        assert_eq!(r.app_root, src);

        let home_override = PathBuf::from("E:/isolated");
        let r2 = resolve_roots(false, None, None, None, Some(&home_override), Some(&src));
        assert_eq!(r2.bundle_root, src);
        assert_eq!(r2.app_root, home_override);
    }

    #[test]
    fn test_frozen_roots_precedence() {
        let bundle = PathBuf::from("C:/Program Files/LitPrism");
        let localapp = PathBuf::from("C:/Users/u/AppData/Local");
        let home = PathBuf::from("C:/Users/u");
        let override_dir = PathBuf::from("D:/custom-litprism");

        let r1 = resolve_roots(
            true,
            Some(&bundle),
            Some(&localapp),
            Some(&home),
            Some(&override_dir),
            None,
        );
        assert_eq!(r1.bundle_root, bundle);
        assert_eq!(r1.app_root, override_dir);

        let r2 = resolve_roots(true, Some(&bundle), Some(&localapp), Some(&home), None, None);
        assert_eq!(r2.app_root, localapp.join("LitPrism"));

        let r3 = resolve_roots(true, Some(&bundle), None, Some(&home), None, None);
        assert_eq!(r3.app_root, home.join(".litprism"));
    }
}
