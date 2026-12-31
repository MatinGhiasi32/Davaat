//! Lexical CPU demo request only. The native launcher proves actual local, app-owned storage.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Usage;
pub struct RequestedLibrary { path: PathBuf, pub(crate) timings: bool }
impl RequestedLibrary {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn gated_path(mut args: impl Iterator<Item = OsString>) -> Result<RequestedLibrary, Usage> {
    if args.next().as_deref() != Some(OsStr::new("--allow-cpu-demo"))
        || args.next().as_deref() != Some(OsStr::new("--library"))
    {
        return Err(Usage);
    }
    let path = PathBuf::from(args.next().filter(|p| !p.is_empty()).ok_or(Usage)?);
    let timings = match args.next() {
        None => false,
        Some(flag) if flag == "--nav-timings" => true,
        _ => return Err(Usage),
    };
    if args.next().is_some() {
        return Err(Usage);
    }
    Ok(RequestedLibrary { path, timings })
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupMode { Direct, Explicit }

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl StartupMode {
    pub(crate) fn from_first_arg(first: Option<&OsString>) -> Self {
        if first.is_none() { Self::Direct } else { Self::Explicit }
    }

    pub(crate) fn detach_console<T>(self, detach: impl FnOnce() -> T) {
        if self == Self::Direct { let _ = detach(); }
    }
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StartupArgError { Usage, LocalAppData }

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl StartupArgError {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::Usage => r"Usage: Davaat.exe --allow-cpu-demo --library <LocalAppData\NightInkCpuDemoV1\notes.db> [--nav-timings]",
            Self::LocalAppData => "LOCALAPPDATA is missing or not an ordinary demo path. No library was opened.",
        }
    }
}

/// Only an entirely empty argument list can consult LOCALAPPDATA. A nonempty list uses the
/// original strict argument parser, with no fallback if even one argument is wrong.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) fn startup_path(
    mut args: impl Iterator<Item = OsString>,
    local_app_data: impl FnOnce() -> Option<OsString>,
) -> Result<RequestedLibrary, StartupArgError> {
    if let Some(first) = args.next() {
        return gated_path(std::iter::once(first).chain(args)).map_err(|_| StartupArgError::Usage);
    }
    let local = local_app_data().and_then(|path| path.into_string().ok()).ok_or(StartupArgError::LocalAppData)?;
    let path = crate::local_policy::demo_path(&local).ok_or(StartupArgError::LocalAppData)?;
    Ok(RequestedLibrary { path: PathBuf::from(path), timings: false })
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

    #[test]
    fn timing_records_require_one_trailing_flag_and_the_existing_gate() {
        let path = r"C:\Users\Demo\AppData\Local\NightInkCpuDemoV1\notes.db";
        let flag = "--nav-timings";
        assert!(!parse(&["--allow-cpu-demo", "--library", path]).ok().unwrap().timings);
        assert!(parse(&["--allow-cpu-demo", "--library", path, flag]).ok().unwrap().timings);
        assert!(parse(&["--allow-cpu-demo", "--library", path, flag, flag]).is_err());
        assert!(parse(&[flag]).is_err());
    }

    #[test]
    fn only_a_truly_empty_argument_list_detaches_the_console() {
        let mut empty = std::iter::empty::<OsString>().peekable();
        let mode = StartupMode::from_first_arg(empty.peek());
        assert_eq!(mode, StartupMode::Direct);
        let mut calls = 0;
        mode.detach_console(|| calls += 1);
        assert_eq!(calls, 1);
        for first in ["--allow-cpu-demo", "--library", "--unknown", ""] {
            let mut args = std::iter::once(OsString::from(first)).peekable();
            let mode = StartupMode::from_first_arg(args.peek());
            assert_eq!(mode, StartupMode::Explicit);
            mode.detach_console(|| panic!("a supplied argument cannot detach the console"));
            assert_eq!(args.next().as_deref(), Some(OsStr::new(first)));
        }
    }

    #[test]
    fn failed_detach_does_not_prevent_normal_zero_argument_resolution() {
        let mut args = std::iter::empty::<OsString>().peekable();
        let mode = StartupMode::from_first_arg(args.peek());
        mode.detach_console(|| Err::<(), _>("synthetic detach refusal"));
        let request = startup_path(args, || Some(r"C:\Users\Demo\AppData\Local".into())).ok().unwrap();
        assert_eq!(request.path(), Path::new(r"C:\Users\Demo\AppData\Local\NightInkCpuDemoV1\notes.db"));
    }

    #[test]
    fn double_click_names_only_the_wrapper_library() {
        assert!(StartupArgError::Usage.message().starts_with("Usage: Davaat.exe --allow-cpu-demo --library "));
        let local = r"C:\Users\Demo Name-2\AppData\Local";
        let expected = Path::new(r"C:\Users\Demo Name-2\AppData\Local\NightInkCpuDemoV1\notes.db");
        let picked = startup_path(std::iter::empty(), || Some(local.into())).ok().unwrap();
        assert_eq!(picked.path(), expected);
        assert_eq!(crate::local_policy::select(local, local, picked.path().to_str().unwrap()).as_deref(), expected.to_str());
        assert!(crate::local_policy::select(local, r"C:\Users\Different\AppData\Local", picked.path().to_str().unwrap()).is_none());
    }

    #[test]
    fn supplied_arguments_keep_the_original_gate_without_reading_environment() {
        let path = r"C:\Users\Demo\AppData\Local\NightInkCpuDemoV1\notes.db";
        let select = |args: &[&str]| startup_path(args.iter().map(OsString::from), || panic!("a supplied argument cannot trigger default discovery"));
        for path in [path, r"Z:\not-canonical\原样.db"] {
            let args = ["--allow-cpu-demo", "--library", path];
            assert_eq!(select(&args).ok().unwrap().path(), parse(&args).ok().unwrap().path());
        }
        for args in [
            vec![""], vec!["--allow-cpu-demo"], vec!["--library", path],
            vec!["--allow-cpu-demo", "--library"], vec!["--allow-cpu-demo", "--library", ""],
            vec!["--library", path, "--allow-cpu-demo"], vec!["--unknown"],
            vec!["--allow-cpu-demo", "--library", path, "--unknown"],
        ] {
            assert_eq!(select(&args).err(), Some(StartupArgError::Usage));
        }
    }

    #[test]
    fn missing_or_nonordinary_local_app_data_is_a_readable_no_open_refusal() {
        let rejected = |env| {
            let refusal = startup_path(std::iter::empty(), || env).err().unwrap();
            assert_eq!(refusal, StartupArgError::LocalAppData);
            assert_eq!(refusal.message(), "LOCALAPPDATA is missing or not an ordinary demo path. No library was opened.");
        };
        rejected(None);
        for local in ["", "relative", r"C:Users\Demo\AppData\Local", r"c:\Users\Demo\AppData\Local",
            r"\\server\Users\Demo\AppData\Local", r"\\?\C:\Users\Demo\AppData\Local",
            r"C:\Users\..\AppData\Local", r"C:\Users\CON\AppData\Local", r"C:\Users\é\AppData\Local",
            r"C:\Users\Demo\AppData\Local\", r"C:/Users/Demo/AppData/Local", r"C:\Users\Demo&name\AppData\Local"] {
            rejected(Some(local.into()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            rejected(Some(OsString::from_vec(vec![0xff])));
        }
    }
}
