//! `open "name"`: the real lookups behind [`crate::open::resolve`] (profile
//! folders, the Start menu folders, the Store apps of `shell:AppsFolder`, App
//! Paths) and the launch itself: ShellExecuteW with the verb "open" and never
//! a parameter string. Every decision is in [`crate::open`]; this only reads
//! the PC and hands the checked result to the shell.
//!
//! The shell wants a single-threaded COM apartment and the session thread
//! lives in the multithreaded one (`win::init`), so each call runs on a
//! short-lived thread of its own. That thread also bounds the wait: a launch
//! that hangs (a consent prompt nobody answers) ends as `open_failed` instead
//! of holding the session.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Programs, FOLDERID_Videos, IEnumShellItems, IShellItem,
    KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderPath, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{SHOW_WINDOW_CMD, SW_SHOWNOACTIVATE, SW_SHOWNORMAL};
use windows::core::{GUID, PCWSTR, PWSTR, w};

use crate::open::{self as rules, KnownFolder, Lookups, OpenError, OpenTarget};

/// How long one `open` may take: reading the Start menu, then the shell.
const TIMEOUT: Duration = Duration::from_secs(20);
/// Start menu folders are read this deep and no deeper.
const MAX_DEPTH: usize = 6;
/// The most Start menu entries read from one source.
const MAX_ENTRIES: usize = 4000;

/// Resolve `name` with the real OS lookups and launch it. Ok("open-app" |
/// "open-folder" | "open-link") is the `observed.via` value; Err is the wire
/// reason ("open_not_found", "open_scheme_refused", "open_invalid_url", or
/// "open_failed: <short OS reason>").
pub fn open(name: &str) -> Result<&'static str, String> {
    open_as(name, SW_SHOWNORMAL)
}

/// [`open`], asking for a window that does not take the focus (the macOS
/// client's rule for background mode: open without bringing anything
/// forward). It is a request: the program decides how its first window shows.
pub fn open_behind(name: &str) -> Result<&'static str, String> {
    open_as(name, SW_SHOWNOACTIVATE)
}

fn open_as(name: &str, show: SHOW_WINDOW_CMD) -> Result<&'static str, String> {
    let name = name.to_string();
    on_shell_thread(move || {
        let target = resolve_here(&name).map_err(reason)?;
        launch(&target, show)?;
        Ok(target.via())
    })?
}

/// What `name` would open on this PC, without opening it (for dry-run).
/// Err is the same wire reason [`open`] gives.
pub fn resolve(name: &str) -> Result<OpenTarget, String> {
    let name = name.to_string();
    on_shell_thread(move || resolve_here(&name).map_err(reason))?
}

fn reason(e: OpenError) -> String {
    e.as_str().to_string()
}

/// A COM single-threaded apartment for the current thread, left on drop.
struct Apartment;

impl Apartment {
    fn enter() -> Result<Apartment, String> {
        // SAFETY: the first COM call on a thread this module started; every
        // success is balanced by the CoUninitialize in Drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_err() {
            return Err(format!("open_failed: COM {hr}"));
        }
        Ok(Apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances the successful CoInitializeEx of `enter`, on the
        // same thread, after every COM object of `work` was released.
        unsafe { CoUninitialize() };
    }
}

/// Run `work` on a thread of its own inside a single-threaded apartment and
/// wait for it, at most [`TIMEOUT`]. A thread that is still busy then is left
/// to finish on its own; it owns everything it uses.
fn on_shell_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (done, result) = mpsc::channel();
    std::thread::Builder::new()
        .name("freefall-open".into())
        .spawn(move || {
            // The apartment is entered before `work` and left after it returned.
            let _ = done.send(Apartment::enter().map(|_apartment| work()));
        })
        .map_err(|e| format!("open_failed: {e}"))?;
    match result.recv_timeout(TIMEOUT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err("open_failed: timed out".into()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("open_failed: the launcher stopped".into()),
    }
}

fn resolve_here(name: &str) -> Result<OpenTarget, OpenError> {
    // Without a profile folder `~` and the folder names resolve to nothing.
    let home = known(&FOLDERID_Profile).unwrap_or_default();
    rules::resolve(
        name,
        &Lookups {
            home: &home,
            is_folder: &is_folder,
            known_folder: &known_folder,
            shortcuts: &shortcuts,
            store_apps: &store_apps,
            app_path: &app_path,
        },
    )
}

/// Hand a resolved target to the shell: verb "open", no parameters.
fn launch(target: &OpenTarget, show: SHOW_WINDOW_CMD) -> Result<(), String> {
    let (file, folder) = rules::shell_target(target).ok_or("open_failed: not a launchable target")?;
    let file = wide(&file).ok_or("open_failed: not a launchable target")?;
    let folder = match folder {
        Some(folder) => Some(wide(&folder).ok_or("open_failed: not a launchable target")?),
        None => None,
    };
    let start_in = folder.as_ref().map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr()));
    // SAFETY: `file` and `folder` are NUL-terminated and outlive the call; no
    // owner window and a null parameter string.
    let code =
        unsafe { ShellExecuteW(None, w!("open"), PCWSTR(file.as_ptr()), PCWSTR::null(), start_in, show) }.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("open_failed: {}", rules::shell_error(code)))
    }
}

/// UTF-16 with the terminating NUL; None when the text holds a NUL itself.
fn wide(text: &str) -> Option<Vec<u16>> {
    (!text.contains('\0')).then(|| text.encode_utf16().chain(Some(0)).collect())
}

/// Copy a string the shell allocated and free it.
fn take(text: PWSTR) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: a NUL-terminated string the shell allocated with CoTaskMemAlloc
    // for this caller; it is read once and freed once.
    unsafe {
        let copy = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as *const c_void));
        copy
    }
}

/// Where Windows keeps a known folder (the profile, Desktop, the Start menu).
fn known(id: &GUID) -> Option<PathBuf> {
    // SAFETY: a valid folder id for the current user; `take` frees the path.
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    take(path).map(PathBuf::from)
}

fn known_folder(kind: KnownFolder) -> Option<PathBuf> {
    known(&match kind {
        KnownFolder::Home => FOLDERID_Profile,
        KnownFolder::Desktop => FOLDERID_Desktop,
        KnownFolder::Documents => FOLDERID_Documents,
        KnownFolder::Downloads => FOLDERID_Downloads,
        KnownFolder::Pictures => FOLDERID_Pictures,
        KnownFolder::Music => FOLDERID_Music,
        KnownFolder::Videos => FOLDERID_Videos,
    })
}

/// Only ever asked about a normalized path on a drive letter (see the rules).
fn is_folder(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// Every `.lnk` under the all-users and the per-user Start Menu "Programs"
/// folders, each under its file name and, when Start shows another one (the
/// translated name of a Windows tool), under that name too.
fn shortcuts() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for root in [FOLDERID_CommonPrograms, FOLDERID_Programs] {
        let Some(root) = known(&root) else { continue };
        let mut found = Vec::new();
        walk(&root, 0, &mut found);
        // The same order on every run: which of two equal names is first is decided here.
        found.sort();
        for path in found {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let stem = stem.to_string();
            if let Some(shown) = shown_name(&path).filter(|shown| *shown != stem) {
                out.push((shown, path.clone()));
            }
            out.push((stem, path));
        }
    }
    out
}

/// The `.lnk` files under `dir`. Folders that are links (junctions, symbolic
/// links) are not followed.
fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_ENTRIES {
            return;
        }
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() {
            if depth < MAX_DEPTH {
                walk(&path, depth + 1, out);
            }
        } else if kind.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
            out.push(path);
        }
    }
}

/// The name the shell shows for a file (for `Task Manager.lnk` on a Spanish
/// PC, "Administrador de tareas").
fn shown_name(path: &Path) -> Option<String> {
    let path = wide(path.to_str()?)?;
    // SAFETY: `path` is NUL-terminated and outlives the call; no bind context.
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None) }.ok()?;
    shell_name(&item, SIGDN_NORMALDISPLAY)
}

fn shell_name(item: &IShellItem, form: SIGDN) -> Option<String> {
    // SAFETY: a live shell item; `take` frees the returned name.
    take(unsafe { item.GetDisplayName(form) }.ok()?)
}

/// (display name, AUMID) for the Store apps Start lists. `shell:AppsFolder`
/// also lists desktop programs, under a path, a GUID or a URL; only Store
/// identities are kept (those programs are found through their shortcuts).
fn store_apps() -> Vec<(String, String)> {
    let mut out = Vec::new();
    // SAFETY: a constant parsing name; no bind context.
    let Ok(folder) = (unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(w!("shell:AppsFolder"), None) }) else {
        return out;
    };
    // SAFETY: a live shell item and a valid handler id; no bind context.
    let Ok(items) = (unsafe { folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) }) else {
        return out;
    };
    for _ in 0..MAX_ENTRIES {
        let mut slot = [None];
        let mut fetched = 0u32;
        // SAFETY: one slot and a valid count, both alive for the call.
        if unsafe { items.Next(&mut slot, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        let Some(item) = slot[0].take() else { break };
        let (Some(name), Some(id)) = (
            shell_name(&item, SIGDN_NORMALDISPLAY),
            shell_name(&item, SIGDN_PARENTRELATIVEPARSING),
        ) else {
            continue;
        };
        if rules::is_packaged_aumid(&id) {
            out.push((name, id));
        }
    }
    out
}

/// App Paths: `<name>.exe` under the per-user key, then the machine key. The
/// value must name an existing program on a local drive.
fn app_path(name: &str) -> Option<PathBuf> {
    let key = wide(&format!(
        r"Software\Microsoft\Windows\CurrentVersion\App Paths\{name}.exe"
    ))?;
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|hive| {
        let path = rules::exe_path(&default_value(hive, &key)?)?;
        std::fs::metadata(&path).is_ok_and(|m| m.is_file()).then_some(path)
    })
}

/// A key's default value when it is text (environment names expanded).
fn default_value(hive: HKEY, key: &[u16]) -> Option<String> {
    let mut text = [0u16; 1024];
    let mut bytes = size_of_val(&text) as u32;
    // SAFETY: `key` is NUL-terminated; `text` holds `bytes` bytes and `bytes`
    // is updated to the size written, all alive for the call.
    let status = unsafe {
        RegGetValueW(
            hive,
            PCWSTR(key.as_ptr()),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let written = &text[..(bytes as usize / 2).min(text.len())];
    let end = written.iter().position(|c| *c == 0).unwrap_or(written.len());
    Some(String::from_utf16_lossy(&written[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Nothing here opens a window: every name below either resolves without
    // being launched or is refused before the shell is reached.

    #[test]
    fn folders_of_this_pc_resolve_and_programs_by_path_do_not() {
        let home = known(&FOLDERID_Profile).expect("a profile folder");
        let home = home.to_str().expect("a profile path in Unicode");
        for name in ["home", "~", "inicio"] {
            match resolve(name) {
                Ok(OpenTarget::Folder(path)) => {
                    assert!(
                        path.to_str().is_some_and(|p| p.eq_ignore_ascii_case(home)),
                        "{name}: {path:?}"
                    )
                }
                other => panic!("{name}: {other:?}"),
            }
        }
        let windows = std::env::var("SystemRoot").expect("SystemRoot");
        assert!(matches!(resolve(&windows), Ok(OpenTarget::Folder(_))), "{windows}");
        for program in [r"System32\cmd.exe", r"System32\notepad.exe", "explorer.exe", "win.ini"] {
            let path = format!(r"{windows}\{program}");
            assert_eq!(resolve(&path), Err("open_not_found".to_string()), "{path}");
        }
    }

    #[test]
    fn refusals_never_reach_the_shell() {
        // Each of these is refused before any lookup, so `open` cannot launch anything.
        for (name, why) in [
            ("file:///C:/Windows/System32/cmd.exe", "open_scheme_refused"),
            ("ms-settings:display", "open_scheme_refused"),
            ("shell:startup", "open_scheme_refused"),
            ("https://user:secret@example.org", "open_invalid_url"),
            ("mailto:a@example.org?attach=x", "open_invalid_url"),
            (r"\\localhost\c$", "open_not_found"),
            (r"\\?\C:\Windows", "open_not_found"),
            ("%COMSPEC%", "open_not_found"),
            ("uninstall", "open_not_found"),
            ("", "open_not_found"),
        ] {
            assert_eq!(open(name), Err(why.to_string()), "{name}");
            assert_eq!(open_behind(name), Err(why.to_string()), "{name}");
            assert_eq!(resolve(name), Err(why.to_string()), "{name}");
        }
        // These read the real Start menu, so they are only resolved, never opened.
        assert_eq!(resolve("freefall no such app 7f3a"), Err("open_not_found".to_string()));
        assert_eq!(
            resolve("https://example.org/a?b=c"),
            Ok(OpenTarget::Link("https://example.org/a?b=c".into()))
        );
    }

    #[test]
    fn the_start_menu_lists_only_shortcuts_and_store_identities() {
        let (shortcuts, store) = on_shell_thread(|| (shortcuts(), store_apps())).expect("the shell thread");
        for (name, path) in &shortcuts {
            assert!(!name.is_empty());
            assert!(path.is_absolute(), "{}", path.display());
            assert!(
                path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")),
                "{}",
                path.display()
            );
        }
        for (name, id) in &store {
            assert!(!name.is_empty());
            assert!(rules::is_packaged_aumid(id), "{id}");
        }
    }

    #[test]
    fn a_target_that_is_not_checked_is_not_launched() {
        for target in [
            OpenTarget::Link("ms-settings:display".into()),
            OpenTarget::App(PathBuf::from(r"C:\Windows\System32\cmd.exe /c exit")),
            OpenTarget::Folder(PathBuf::from(r"\\localhost\c$")),
            OpenTarget::Aumid("Chrome".into()),
        ] {
            assert_eq!(
                launch(&target, SW_SHOWNORMAL),
                Err("open_failed: not a launchable target".to_string()),
                "{target:?}"
            );
        }
    }

    /// What a few names resolve to on this PC, printed; nothing is launched:
    /// `cargo test --locked -p freefall-windows --lib win::launch -- --ignored --nocapture`
    #[test]
    #[ignore = "prints this PC's Start menu names; run by hand"]
    fn prints_what_names_resolve_to() {
        let started = std::time::Instant::now();
        let (shortcuts, store) = on_shell_thread(|| (shortcuts(), store_apps())).expect("the shell thread");
        println!(
            "{} shortcut names, {} Store apps, read in {:?}",
            shortcuts.len(),
            store.len(),
            started.elapsed()
        );
        for name in [
            "home",
            "downloads",
            "escritorio",
            "documentos",
            "imágenes",
            "música",
            "videos",
            "~",
            "notepad",
            "bloc de notas",
            "calculadora",
            "calc",
            "paint",
            "explorador de archivos",
            "configuración",
            "settings",
            "chrome",
            "word",
            "excel",
            "edge",
            "vscode",
            "terminal",
            "cmd",
            "powershell",
            "administrador de tareas",
            "task manager",
            "panel de control",
            "wmplayer",
            "whatsapp",
            "spotify",
            "docker",
            "obsidian",
            "git",
            "navegador",
            "https://example.com",
        ] {
            let started = std::time::Instant::now();
            println!("{name:?} -> {:?} ({:?})", resolve(name), started.elapsed());
        }
    }
}
