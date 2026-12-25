//! Lexical opt-in only. A launcher must additionally prove actual local, app-owned storage.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Usage;
pub struct RequestedLibrary(PathBuf);
impl RequestedLibrary {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

pub fn gated_path(mut args: impl Iterator<Item = OsString>) -> Result<RequestedLibrary, Usage> {
    if args.next().as_deref() != Some(OsStr::new("--allow-cpu-demo"))
        || args.next().as_deref() != Some(OsStr::new("--library"))
    {
        return Err(Usage);
    }
    let path = PathBuf::from(args.next().filter(|p| !p.is_empty()).ok_or(Usage)?);
    if args.next().is_some() {
        return Err(Usage);
    }
    Ok(RequestedLibrary(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(args: &[&str]) -> Result<RequestedLibrary, Usage> {
        gated_path(args.iter().map(OsString::from))
    }

    #[test]
    fn runtime_opt_in_never_guesses_or_accepts_extra_options() {
        let path = r"C:\Users\Demo\AppData\Local\NightInkCpuDemoV1\notes.db";
        assert_eq!(
            parse(&["--allow-cpu-demo", "--library", path])
                .ok()
                .unwrap()
                .path(),
            Path::new(path)
        );
        for args in [
            vec![],
            vec!["--library", path],
            vec!["--allow-cpu-demo", "--library"],
            vec!["--allow-cpu-demo", "--library", ""],
            vec!["--allow-cpu-demo", "--library", path, "--anything"],
            vec!["--library", path, "--allow-cpu-demo"],
        ] {
            assert!(parse(&args).is_err());
        }
    }
}
