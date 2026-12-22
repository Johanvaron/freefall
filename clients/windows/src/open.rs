//! `open "name"` on Windows, pure: what a name sent by the brain may open.
//!
//! Port of the macOS client's rules (`app/Sources/FreefallCore/OpenTarget.swift`).
//! The name is text a model chose and it runs on a real PC, so every rule
//! refuses by default:
//!
//! - a link is http, https or mailto and nothing else; a refused scheme never
//!   falls through to an app lookup (`ms-settings:`, `shell:`, `file:` and
//!   every other handler stay closed);
//! - a path is an existing plain folder on a local drive, never a file, a
//!   program or a network path (`\\server\share` is refused before anything
//!   touches the file system, so no name can make this PC call a server);
//! - an app is a Start menu entry (a shortcut or a Store app) or an App Paths
//!   program, found by name; no path, no arguments, ever.
//!
//! Everything read from the PC is injected ([`Lookups`]), so the tests need no
//! real apps and run on any OS. `win/launch.rs` supplies the real lookups and
//! hands the result to ShellExecuteW.

use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};

/// The longest name or link accepted (the limit `Line::Open` already applies).
pub const MAX_CHARS: usize = 200;

/// What a name resolved to. Built only by [`resolve`]; [`shell_target`]
/// checks it again before anything is launched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    /// An existing plain folder, opened in Explorer.
    Folder(PathBuf),
    /// A Start-menu shortcut (.lnk) or an App Paths executable to launch.
    App(PathBuf),
    /// A Store app, launched as `shell:AppsFolder\<aumid>`.
    Aumid(String),
    /// http, https or mailto, opened with the default handler.
    Link(String),
}

impl OpenTarget {
    /// The `observed.via` value reported once the target was launched.
    pub fn via(&self) -> &'static str {
        match self {
            OpenTarget::Folder(_) => "open-folder",
            OpenTarget::App(_) | OpenTarget::Aumid(_) => "open-app",
            OpenTarget::Link(_) => "open-link",
        }
    }
}

/// Why a name was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// A link whose scheme is not http, https or mailto.
    Scheme,
    /// An http, https or mailto link that is not a plain, safe address.
    InvalidUrl,
    /// Anything else: no such folder or app, or a name that is never looked up.
    NotFound,
}

impl OpenError {
    /// The wire reason sent back to the brain (the macOS client's strings).
    pub fn as_str(self) -> &'static str {
        match self {
            OpenError::Scheme => "open_scheme_refused",
            OpenError::InvalidUrl => "open_invalid_url",
            OpenError::NotFound => "open_not_found",
        }
    }
}

/// A folder of the user's profile that a spoken name can mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
}

impl KnownFolder {
    /// The folder's name under the home folder when Windows does not say
    /// where it is (the name on disk is English in every display language).
    fn dir(self) -> &'static str {
        match self {
            KnownFolder::Home => "",
            KnownFolder::Desktop => "Desktop",
            KnownFolder::Documents => "Documents",
            KnownFolder::Downloads => "Downloads",
            KnownFolder::Pictures => "Pictures",
            KnownFolder::Music => "Music",
            KnownFolder::Videos => "Videos",
        }
    }
}

/// Everything the resolver needs from the OS, injected so tests need no real apps.
pub struct Lookups<'a> {
    /// The user's home folder (`C:\...`), for `~` and the spoken folder names.
    pub home: &'a Path,
    /// True when the path is an existing folder. Only ever asked about a
    /// normalized path on a local drive letter.
    pub is_folder: &'a dyn Fn(&Path) -> bool,
    /// Where Windows keeps a profile folder (OneDrive can move Desktop,
    /// Documents and Pictures); None means `<home>\<English name>`. Never
    /// asked for [`KnownFolder::Home`].
    pub known_folder: &'a dyn Fn(KnownFolder) -> Option<PathBuf>,
    /// (display name, full path) for every shortcut under both Start Menu
    /// "Programs" folders, recursive. One shortcut may be listed under two
    /// names (its file name and the translated name Start shows).
    pub shortcuts: &'a dyn Fn() -> Vec<(String, PathBuf)>,
    /// (display name, AUMID) for the Store apps of `shell:AppsFolder`.
    pub store_apps: &'a dyn Fn() -> Vec<(String, String)>,
    /// App Paths lookup: "chrome" -> full path of chrome.exe, if registered.
    pub app_path: &'a dyn Fn(&str) -> Option<PathBuf>,
}

/// Characters no folder or app name may hold: quoting and command characters.
const REFUSED: [char; 7] = ['"', '&', '|', '<', '>', '^', '%'];

/// Spoken folder names (lower case, no accents), English and Spanish.
const FOLDERS: &[(&[&str], KnownFolder)] = &[
    (
        &["home", "home folder", "inicio", "carpeta personal"],
        KnownFolder::Home,
    ),
    (&["desktop", "escritorio"], KnownFolder::Desktop),
    (&["documents", "documentos"], KnownFolder::Documents),
    (&["downloads", "descargas"], KnownFolder::Downloads),
    (&["pictures", "imagenes", "fotos"], KnownFolder::Pictures),
    (&["music", "musica"], KnownFolder::Music),
    (&["videos", "movies"], KnownFolder::Videos),
];

/// What a well-known name opens when nothing installed carries any of its names.
#[derive(Clone, Copy, PartialEq)]
enum Fallback {
    None,
    /// The Settings app by its fixed identity. This is the only way in:
    /// `ms-settings:` is a scheme, and schemes from the brain are refused.
    Settings,
    /// An Explorer window on the home folder.
    Explorer,
}

/// Settings, the same package on Windows 10 and 11.
const SETTINGS_AUMID: &str = "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";

/// Names that mean the same app (lower case, no accents): what people say in
/// English and Spanish, and what Windows calls it in either language. A name
/// in a row is looked up under every name of that row, as an exact name only.
const SAME_APP: &[(&[&str], Fallback)] = &[
    (&["notepad", "bloc de notas"], Fallback::None),
    (&["calculator", "calculadora", "calc"], Fallback::None),
    (&["paint", "mspaint"], Fallback::None),
    (
        &[
            "file explorer",
            "explorer",
            "windows explorer",
            "explorador de archivos",
            "explorador",
            "explorador de windows",
        ],
        Fallback::Explorer,
    ),
    (
        &[
            "settings",
            "windows settings",
            "configuracion",
            "configuracion de windows",
            "ajustes",
        ],
        Fallback::Settings,
    ),
    (&["command prompt", "cmd", "simbolo del sistema"], Fallback::None),
    (&["task manager", "administrador de tareas"], Fallback::None),
    (&["control panel", "panel de control"], Fallback::None),
    (&["terminal", "windows terminal", "wt"], Fallback::None),
    (&["photos", "microsoft photos", "fotos"], Fallback::None),
    (&["camera", "camara"], Fallback::None),
    (&["clock", "reloj"], Fallback::None),
    (&["snipping tool", "herramienta recortes", "recortes"], Fallback::None),
    (&["sticky notes", "notas rapidas"], Fallback::None),
    (&["media player", "reproductor multimedia"], Fallback::None),
    (
        &["microsoft store", "store", "tienda", "tienda de microsoft"],
        Fallback::None,
    ),
    (&["word", "microsoft word", "winword"], Fallback::None),
    (&["excel", "microsoft excel"], Fallback::None),
    (&["powerpoint", "microsoft powerpoint", "powerpnt"], Fallback::None),
    (&["outlook", "microsoft outlook"], Fallback::None),
    (&["edge", "microsoft edge", "msedge"], Fallback::None),
    (&["chrome", "google chrome"], Fallback::None),
    (&["teams", "microsoft teams"], Fallback::None),
    (&["visual studio code", "vs code", "vscode", "code"], Fallback::None),
];

/// What `name` opens, or why it is refused. Nothing is launched here.
///
/// In order: a link (anything that starts like `scheme:`), a typed path
/// (`X:\...`, `~`, `~\...`), a spoken folder name, an app name.
pub fn resolve(name: &str, look: &Lookups) -> Result<OpenTarget, OpenError> {
    let text = name.trim();
    // `C:\Users` starts like a one-letter scheme. It is a path, and a path
    // only: it is never read as a link and never as an app name.
    let drive = has_drive(text);
    if !drive && let Some(url) = link(text)? {
        return Ok(OpenTarget::Link(url));
    }
    if text.is_empty()
        || text.chars().count() > MAX_CHARS
        || text.chars().any(|c| c.is_control() || REFUSED.contains(&c))
    {
        return Err(OpenError::NotFound);
    }
    let found = if drive || text.starts_with(['~', '\\', '/']) {
        typed_folder(text, look)
    } else {
        spoken_folder(text, look).or_else(|| app(text, look))
    };
    found.ok_or(OpenError::NotFound)
}

// ---------------------------------------------------------------- links

/// The link `text` is, None when it does not start like `scheme:`.
///
/// Port of the macOS client's `linkURL`: only http, https and mailto; at most
/// [`MAX_CHARS`] characters; no backslash; nothing invisible once the percent
/// escapes are decoded; no `user:password@`; for http(s) a host without `%`
/// and a real port; for mailto one plain address with only `subject` and
/// `body` fields. Stricter in one way: only the characters of RFC 3986 are
/// accepted (ASCII; no space, quote, `<`, `>`, `^`, backtick, `{`, `|`, `}`),
/// since the text reaches the handler's command line as it is.
pub fn link(text: &str) -> Result<Option<String>, OpenError> {
    let Some(colon) = scheme_end(text) else {
        return Ok(None);
    };
    let scheme = text[..colon].to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
        return Err(OpenError::Scheme);
    }
    let rest = &text[colon + 1..];
    let plain = text.chars().count() <= MAX_CHARS && text.chars().all(url_char) && decodes_to_visible_text(text);
    let valid = if scheme == "mailto" {
        mailto_ok(rest)
    } else {
        web_ok(rest)
    };
    if plain && valid {
        Ok(Some(format!("{scheme}:{rest}")))
    } else {
        Err(OpenError::InvalidUrl)
    }
}

/// `^[a-zA-Z][a-zA-Z0-9+.-]*:`: the index of the colon.
fn scheme_end(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    if !b.first()?.is_ascii_alphabetic() {
        return None;
    }
    let i = 1 + b[1..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-'))
        .count();
    (b.get(i) == Some(&b':')).then_some(i)
}

/// The characters RFC 3986 allows in a URI, plus `%` for an escape.
fn url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c)
}

/// Every `%` starts a two-digit escape, the decoded bytes are UTF-8, and no
/// decoded character is a control, a format or an invisible one (a line
/// break in a mail header, a right-to-left override in a file name).
fn decodes_to_visible_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
            let (Some(hi), Some(lo)) = (hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) else {
                return false;
            };
            decoded.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).is_ok_and(|s| !s.chars().any(hidden))
}

/// Control characters, white space other than a space, and the format,
/// filler and private-use characters that do not show (std has no Unicode
/// category table; these are the ranges of Cf plus the usual fillers).
fn hidden(c: char) -> bool {
    c.is_control()
        || (c != ' ' && c.is_whitespace())
        || matches!(
            c as u32,
            0xAD | 0x34F
                | 0x600..=0x605
                | 0x61C
                | 0x6DD
                | 0x70F
                | 0x8E2
                | 0x115F
                | 0x1160
                | 0x17B4
                | 0x17B5
                | 0x180B..=0x180F
                | 0x200B..=0x200F
                | 0x202A..=0x202E
                | 0x2060..=0x206F
                | 0x3164
                | 0xE000..=0xF8FF
                | 0xFE00..=0xFE0F
                | 0xFEFF
                | 0xFFA0
                | 0xFFF9..=0xFFFB
                | 0xFFFE
                | 0xFFFF
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0000..=0xE0FFF
                | 0xF0000..=0x10FFFF
        )
}

/// The part after `http:` or `https:`: `//host[:port]` and then anything.
fn web_ok(rest: &str) -> bool {
    let Some(after) = rest.strip_prefix("//") else {
        return false;
    };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let (authority, tail) = after.split_at(end);
    // Brackets belong to an IPv6 host only; `@` would be a user name.
    if tail.contains(['[', ']']) || authority.contains(['@', '%']) {
        return false;
    }
    let (host_ok, port) = match authority.strip_prefix('[') {
        Some(inner) => {
            let Some((address, after)) = inner.split_once(']') else {
                return false;
            };
            let port = match after {
                "" => None,
                p => match p.strip_prefix(':') {
                    Some(p) => Some(p),
                    None => return false,
                },
            };
            (address.parse::<Ipv6Addr>().is_ok(), port)
        }
        None => {
            let (host, port) = match authority.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (authority, None),
            };
            let named = host.starts_with(|c: char| c.is_ascii_alphanumeric())
                && !host.contains("..")
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'));
            (named, port)
        }
    };
    let port_ok = port.is_none_or(|p| {
        !p.is_empty()
            && p.len() <= 5
            && p.bytes().all(|b| b.is_ascii_digit())
            && p.parse::<u32>().is_ok_and(|n| (1..=65535).contains(&n))
    });
    host_ok && port_ok
}

/// The part after `mailto:`: one plain address, then only `subject=` and
/// `body=` fields (never `cc`, `bcc`, `attach` or another mail-client option).
fn mailto_ok(rest: &str) -> bool {
    if rest.contains('#') {
        return false;
    }
    let (address, query) = match rest.split_once('?') {
        Some((a, q)) => (a, Some(q)),
        None => (rest, None),
    };
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    let plain =
        |s: &str, extra: &[char]| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(&c));
    plain(local, &['.', '_', '+', '-'])
        && plain(domain, &['.', '_', '-'])
        && query.is_none_or(|q| {
            q.split('&').all(|field| {
                field
                    .split_once('=')
                    .is_some_and(|(key, _)| matches!(key.to_ascii_lowercase().as_str(), "subject" | "body"))
            })
        })
}

// ---------------------------------------------------------------- folders

/// The text starts with a drive letter and a colon.
fn has_drive(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// `X:`, `X:\a\b` or `X:/a/b` as `X:\a\b`, with `.` and `..` resolved; None
/// for anything else: no drive letter (so every `\\server\share`, `\\?\` and
/// `\Windows` form), a drive-relative `X:name`, a `..` above the drive root,
/// and a part that Windows would rewrite or read as something else (a
/// stream `name:stream`, a wildcard, a trailing dot or space).
fn drive_path(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    if chars.next() != Some(':') {
        return None;
    }
    let rest = chars.as_str();
    if !(rest.is_empty() || rest.starts_with(['\\', '/'])) {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => {
                let odd = |c: char| c.is_control() || matches!(c, ':' | '"' | '<' | '>' | '|' | '?' | '*');
                if p.ends_with(['.', ' ']) || p.chars().any(odd) {
                    return None;
                }
                parts.push(p);
            }
        }
    }
    Some(format!("{}:\\{}", drive.to_ascii_uppercase(), parts.join("\\")))
}

/// `path` ends with `ext` (".exe", ".lnk"; any case) after a file name.
fn has_ext(path: &str, ext: &str) -> bool {
    let Some(at) = path.len().checked_sub(ext.len()) else {
        return false;
    };
    path.is_char_boundary(at) && path[at..].eq_ignore_ascii_case(ext) && !path[..at].ends_with(['\\', ':']) && at > 0
}

/// A typed path: `X:\...`, `~`, `~\...` or `~/...`, and only an existing folder.
fn typed_folder(text: &str, look: &Lookups) -> Option<OpenTarget> {
    let path = match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['\\', '/']) => {
            drive_path(&format!("{}{rest}", look.home.to_str()?))?
        }
        // `~someone`.
        Some(_) => return None,
        None => drive_path(text)?,
    };
    folder(path, look)
}

fn folder(path: String, look: &Lookups) -> Option<OpenTarget> {
    let path = PathBuf::from(path);
    (look.is_folder)(&path).then_some(OpenTarget::Folder(path))
}

fn folder_kind(key: &str) -> Option<KnownFolder> {
    FOLDERS
        .iter()
        .find(|(names, _)| names.contains(&key))
        .map(|(_, kind)| *kind)
}

/// "downloads", "Escritorio", "Documents folder", "carpeta de descargas".
/// None when the name is not one of them or the folder is missing; the name
/// may still be an app then.
fn spoken_folder(text: &str, look: &Lookups) -> Option<OpenTarget> {
    let key = fold(text);
    let kind = folder_kind(&key).or_else(|| {
        let inner = key
            .strip_suffix(" folder")
            .or_else(|| key.strip_prefix("carpeta de "))
            .or_else(|| key.strip_prefix("carpeta "))?;
        folder_kind(inner)
    })?;
    let home = look.home.to_str()?;
    let raw = match kind {
        KnownFolder::Home => home.to_string(),
        kind => match (look.known_folder)(kind) {
            Some(path) => path.to_str()?.to_string(),
            None => format!("{home}\\{}", kind.dir()),
        },
    };
    folder(drive_path(&raw)?, look)
}

// ---------------------------------------------------------------- apps

/// Lower case, without the accents of Spanish and its neighbours, white
/// space runs as one space: "  Configuración " and "configuracion" compare equal.
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            // An accent written as a separate combining mark.
            '\u{300}'..='\u{36f}' => continue,
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    out.truncate(out.trim_end().len());
    out
}

/// The words of a folded name: runs of letters and digits.
fn words(folded: &str) -> Vec<&str> {
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

/// False for a Start menu entry that is not the app itself: an uninstaller,
/// a readme, a help file, release notes or a link to a website. Those are
/// never listed, and a name that asks for one is never looked up. "help" and
/// "ayuda" count as whole words only (HelpNDoc is an app).
pub fn launchable_name(name: &str) -> bool {
    const PARTS: [&str; 8] = [
        "uninstall",
        "desinstal",
        "readme",
        "website",
        "sitio web",
        "release notes",
        "documentation",
        "documentacion",
    ];
    const WORDS: [&str; 4] = ["help", "ayuda", "faq", "faqs"];
    let name = fold(name);
    !PARTS.iter().any(|part| name.contains(part)) && !words(&name).iter().any(|word| WORDS.contains(word))
}

/// A Store app's identity, `<Name>_<PublisherId>!<AppId>` and nothing else.
/// The other entries of `shell:AppsFolder` (desktop programs by path, by
/// GUID, by URL) are not accepted: their shortcuts are in the Start menu
/// folders, and a path or a URL must not reach the shell from here.
pub fn is_packaged_aumid(id: &str) -> bool {
    let plain =
        |s: &str, extra: &[char]| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(&c));
    let Some((family, app)) = id.split_once('!') else {
        return false;
    };
    let Some((name, publisher)) = family.rsplit_once('_') else {
        return false;
    };
    id.len() <= MAX_CHARS
        && plain(name, &['.', '-'])
        && publisher.len() == 13
        && plain(publisher, &[])
        && plain(app, &['.', '-', '_'])
}

/// An App Paths value as a program to launch: quotes removed, a full path on
/// a local drive, ending in `.exe`. Whether the file exists is the caller's
/// check; nothing here touches the file system.
pub fn exe_path(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(raw);
    let path = drive_path(raw)?;
    has_ext(&path, ".exe").then(|| PathBuf::from(path))
}

/// One Start menu entry under one of its names.
struct Entry {
    /// Folded display name.
    name: String,
    target: OpenTarget,
}

/// Every launchable Start menu entry: the shortcuts first, then the Store apps.
fn entries(look: &Lookups) -> Vec<Entry> {
    let mut out = Vec::new();
    for (name, path) in (look.shortcuts)() {
        // A shortcut on a local drive only (a Start menu redirected to a
        // server is left out), and a `.lnk` file only.
        let Some(path) = path.to_str().and_then(drive_path).filter(|p| has_ext(p, ".lnk")) else {
            continue;
        };
        let name = fold(&name);
        let name = name.strip_suffix(".lnk").unwrap_or(&name).trim_end();
        if !name.is_empty() && launchable_name(name) {
            out.push(Entry {
                name: name.to_string(),
                target: OpenTarget::App(PathBuf::from(path)),
            });
        }
    }
    for (name, id) in (look.store_apps)() {
        let name = fold(&name);
        if !name.is_empty() && launchable_name(&name) && is_packaged_aumid(&id) {
            out.push(Entry {
                name,
                target: OpenTarget::Aumid(id),
            });
        }
    }
    out
}

/// The entry whose name holds `query` as whole words in a row ("chrome" in
/// "Google Chrome", never "word" in "WordPad"): the shortest name wins, and
/// two different apps with names of that same length resolve to nothing.
fn whole_words<'e>(query: &str, entries: &'e [Entry]) -> Option<&'e Entry> {
    let want = words(query);
    if want.iter().map(|w| w.chars().count()).sum::<usize>() < 2 {
        return None;
    }
    let mut best: Option<&Entry> = None;
    let mut tie = false;
    for entry in entries {
        if !words(&entry.name).windows(want.len()).any(|run| run == want.as_slice()) {
            continue;
        }
        let Some(b) = best else {
            best = Some(entry);
            continue;
        };
        let (len, best_len) = (entry.name.chars().count(), b.name.chars().count());
        if len < best_len {
            best = Some(entry);
            tie = false;
        } else if len == best_len && entry.name != b.name && entry.target != b.target {
            tie = true;
        }
    }
    if tie { None } else { best }
}

/// An app by name: (1) a Start menu entry with exactly that name, (2) an App
/// Paths program `<name>.exe`, (3) the Start menu entry that holds the name
/// as whole words. A well-known name ([`SAME_APP`]) is tried under each of
/// its names in (1) and (2), then opens its fallback if it has one.
fn app(text: &str, look: &Lookups) -> Option<OpenTarget> {
    if text.contains(['\\', '/', ':', '?', '*']) || !launchable_name(text) {
        return None;
    }
    let key = fold(text);
    let key = key
        .strip_suffix(".exe")
        .or_else(|| key.strip_suffix(".lnk"))
        .unwrap_or(&key)
        .trim_end();
    if !key.chars().any(char::is_alphanumeric) {
        return None;
    }
    let row = SAME_APP.iter().find(|(names, _)| names.contains(&key));
    let mut names = vec![key];
    if let Some((same, _)) = row {
        names.extend(same.iter().copied().filter(|n| *n != key));
    }
    let entries = entries(look);
    for name in &names {
        if let Some(entry) = entries.iter().find(|e| e.name == *name) {
            return Some(entry.target.clone());
        }
    }
    for name in &names {
        let registered = (look.app_path)(name).and_then(|p| exe_path(p.to_str()?));
        if let Some(path) = registered {
            return Some(OpenTarget::App(path));
        }
    }
    match row.map(|(_, fallback)| *fallback) {
        Some(Fallback::Settings) => return Some(OpenTarget::Aumid(SETTINGS_AUMID.to_string())),
        Some(Fallback::Explorer) => {
            if let Some(home) = look.home.to_str().and_then(drive_path).and_then(|p| folder(p, look)) {
                return Some(home);
            }
        }
        Some(Fallback::None) | None => {}
    }
    whole_words(key, &entries).map(|entry| entry.target.clone())
}

// ---------------------------------------------------------------- launch

/// What ShellExecuteW is handed for a target: the file string and the
/// working folder. There is never a parameter string. The target is checked
/// once more here, so a value that [`resolve`] could not have returned
/// (a path that is not on a drive, a link with another scheme, an identity
/// that is not a Store app's) is never launched: None.
pub fn shell_target(target: &OpenTarget) -> Option<(String, Option<String>)> {
    match target {
        OpenTarget::Folder(path) => {
            let path = path.to_str()?;
            let checked = drive_path(path).filter(|p| p == path)?;
            // The trailing backslash says "folder": a program named like the
            // folder (`C:\Tools` next to `C:\Tools.exe`) can never run instead.
            Some((format!("{}\\", checked.trim_end_matches('\\')), None))
        }
        OpenTarget::App(path) => {
            let path = path.to_str()?;
            let checked = drive_path(path).filter(|p| p == path)?;
            if has_ext(&checked, ".lnk") {
                return Some((checked, None));
            }
            if !has_ext(&checked, ".exe") {
                return None;
            }
            // A program starts in its own folder, as it does from Explorer.
            let (dir, _) = checked.rsplit_once('\\')?;
            let dir = if dir.ends_with(':') {
                format!("{dir}\\")
            } else {
                dir.to_string()
            };
            Some((checked, Some(dir)))
        }
        OpenTarget::Aumid(id) => is_packaged_aumid(id).then(|| (format!("shell:AppsFolder\\{id}"), None)),
        OpenTarget::Link(url) => (link(url) == Ok(Some(url.clone()))).then(|| (url.clone(), None)),
    }
}

/// A ShellExecuteW result of 32 or less, in words for the brain.
pub fn shell_error(code: isize) -> String {
    match code {
        0 | 8 => "out of memory".into(),
        2 => "file not found".into(),
        3 => "path not found".into(),
        5 => "access denied".into(),
        11 => "not a valid program".into(),
        26 => "sharing violation".into(),
        27 | 31 => "no app is associated with it".into(),
        28..=30 => "the app did not answer".into(),
        32 => "a library was not found".into(),
        other => format!("shell error {other}"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const HOME: &str = r"C:\Homes\me";

    /// A PC: which folders exist and what is installed.
    #[derive(Default)]
    struct Pc {
        folders: Vec<&'static str>,
        known: Vec<(KnownFolder, &'static str)>,
        shortcuts: Vec<(&'static str, &'static str)>,
        store: Vec<(&'static str, &'static str)>,
        app_paths: Vec<(&'static str, &'static str)>,
        /// How many times the file system and the app lists were asked.
        folder_asks: Cell<usize>,
        app_asks: Cell<usize>,
    }

    impl Pc {
        fn resolve(&self, name: &str) -> Result<OpenTarget, OpenError> {
            let is_folder = |p: &Path| {
                self.folder_asks.set(self.folder_asks.get() + 1);
                self.folders.iter().any(|f| Path::new(f) == p)
            };
            let known_folder = |k: KnownFolder| {
                self.known
                    .iter()
                    .find(|(kind, _)| *kind == k)
                    .map(|(_, p)| PathBuf::from(p))
            };
            let shortcuts = || {
                self.app_asks.set(self.app_asks.get() + 1);
                self.shortcuts
                    .iter()
                    .map(|(n, p)| (n.to_string(), PathBuf::from(p)))
                    .collect()
            };
            let store_apps = || {
                self.app_asks.set(self.app_asks.get() + 1);
                self.store
                    .iter()
                    .map(|(n, id)| (n.to_string(), id.to_string()))
                    .collect()
            };
            let app_path = |name: &str| {
                self.app_asks.set(self.app_asks.get() + 1);
                self.app_paths
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(name))
                    .map(|(_, p)| PathBuf::from(p))
            };
            resolve(
                name,
                &Lookups {
                    home: Path::new(HOME),
                    is_folder: &is_folder,
                    known_folder: &known_folder,
                    shortcuts: &shortcuts,
                    store_apps: &store_apps,
                    app_path: &app_path,
                },
            )
        }

        fn asked_nothing(&self) -> bool {
            self.folder_asks.get() == 0 && self.app_asks.get() == 0
        }
    }

    const START: &str = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs";
    const NOTEPAD: &str = "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App";
    const CALCULATOR: &str = "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";

    /// A Windows 11 PC in Spanish, close to a real one.
    fn pc() -> Pc {
        Pc {
            folders: vec![
                r"C:\",
                r"C:\Homes",
                HOME,
                r"C:\Homes\me\Desktop",
                r"C:\Homes\me\Documents",
                r"C:\Homes\me\Downloads",
                r"C:\Homes\me\Pictures",
                r"C:\Homes\me\Music",
                r"C:\Homes\me\Videos",
                r"C:\Homes\me\Projects",
                r"C:\Homes\me\Projects\R&D",
                r"C:\Windows",
                r"D:\Datos",
            ],
            known: vec![],
            shortcuts: vec![
                ("Word", r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Word.lnk"),
                (
                    "Google Chrome",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Google Chrome.lnk",
                ),
                (
                    "Chrome Remote Desktop",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Chrome Remote Desktop.lnk",
                ),
                (
                    "WordPad",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\WordPad.lnk",
                ),
                (
                    "Visual Studio Code",
                    r"C:\Homes\me\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk",
                ),
                (
                    "Visual Studio 2022",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Visual Studio 2022.lnk",
                ),
                (
                    "Docker Desktop",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Docker Desktop.lnk",
                ),
                (
                    "Uninstall Node.js",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Node.js\Uninstall Node.js.lnk",
                ),
                (
                    "Node.js",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Node.js\Node.js.lnk",
                ),
                // One shortcut under its file name and under the name Start shows.
                (
                    "Task Manager",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\System Tools\Task Manager.lnk",
                ),
                (
                    "Administrador de tareas",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\System Tools\Task Manager.lnk",
                ),
                (
                    "File Explorer",
                    r"C:\Homes\me\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\File Explorer.lnk",
                ),
                (
                    "Git CMD",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Git\Git CMD.lnk",
                ),
                (
                    "Git GUI",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Git\Git GUI.lnk",
                ),
                (
                    "Git Bash",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Git\Git Bash.lnk",
                ),
            ],
            store: vec![
                ("Bloc de notas", NOTEPAD),
                ("Calculadora", CALCULATOR),
                ("Configuración", SETTINGS_AUMID),
                ("WhatsApp", "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"),
                ("Spotify", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
                ("Paint", "Microsoft.Paint_8wekyb3d8bbwe!App"),
                ("Obtener ayuda", "Microsoft.GetHelp_8wekyb3d8bbwe!App"),
            ],
            app_paths: vec![
                ("chrome", r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
                (
                    "powershell",
                    r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.exe",
                ),
            ],
            ..Default::default()
        }
    }

    fn folder_of(path: &str) -> Result<OpenTarget, OpenError> {
        Ok(OpenTarget::Folder(PathBuf::from(path)))
    }

    fn shortcut(relative: &str) -> Result<OpenTarget, OpenError> {
        Ok(OpenTarget::App(PathBuf::from(format!(r"{START}\{relative}"))))
    }

    fn store(id: &str) -> Result<OpenTarget, OpenError> {
        Ok(OpenTarget::Aumid(id.to_string()))
    }

    const NOT_FOUND: Result<OpenTarget, OpenError> = Err(OpenError::NotFound);

    #[test]
    fn wire_reasons_and_via_values() {
        assert_eq!(OpenError::Scheme.as_str(), "open_scheme_refused");
        assert_eq!(OpenError::InvalidUrl.as_str(), "open_invalid_url");
        assert_eq!(OpenError::NotFound.as_str(), "open_not_found");
        assert_eq!(OpenTarget::Folder(PathBuf::from(r"C:\x")).via(), "open-folder");
        assert_eq!(OpenTarget::App(PathBuf::from(r"C:\x.lnk")).via(), "open-app");
        assert_eq!(OpenTarget::Aumid(NOTEPAD.into()).via(), "open-app");
        assert_eq!(OpenTarget::Link("https://example.org".into()).via(), "open-link");
    }

    // ------------------------------------------------------------ links

    #[test]
    fn web_links_and_mail_drafts_open_as_links() {
        let pc = pc();
        for (name, url) in [
            ("https://example.org/a?b=c#d", "https://example.org/a?b=c#d"),
            ("  https://example.com  ", "https://example.com"),
            ("HTTP://example.org:8080", "http://example.org:8080"),
            ("https://[::1]/", "https://[::1]/"),
            ("https://[::ffff:1.2.3.4]:443/x", "https://[::ffff:1.2.3.4]:443/x"),
            ("https://example.org/%C3%A9", "https://example.org/%C3%A9"),
            (
                "https://example.org/search?q=%22two%20words%22",
                "https://example.org/search?q=%22two%20words%22",
            ),
            ("mailto:a@example.org", "mailto:a@example.org"),
            ("MailTo:a.b+c@example.org", "mailto:a.b+c@example.org"),
            (
                "mailto:a@example.org?subject=Hi%20there&body=x",
                "mailto:a@example.org?subject=Hi%20there&body=x",
            ),
            ("mailto:a@example.org?Subject=a=b", "mailto:a@example.org?Subject=a=b"),
        ] {
            assert_eq!(pc.resolve(name), Ok(OpenTarget::Link(url.to_string())), "{name}");
        }
        assert!(pc.asked_nothing(), "a link needs no lookup");
    }

    #[test]
    fn every_other_scheme_is_refused_and_never_becomes_an_app_lookup() {
        // An app named like the scheme is installed: it must not be reached.
        let mut pc = pc();
        pc.shortcuts.push(("calculator", r"C:\ProgramData\x\calculator.lnk"));
        pc.app_paths.push(("ms-settings", r"C:\Tools\ms-settings.exe"));
        for name in [
            "file:///C:/Windows/System32/calc.exe",
            "FILE:///etc/passwd",
            "file://server/share/run.exe",
            "javascript:alert(1)",
            "JavaScript:alert(document.cookie)",
            "data:text/html,hello",
            "vbscript:msgbox(1)",
            "ftp://example.com",
            "ssh://user@example.org",
            "smb://server/share",
            "tel:+15555550100",
            "custom:hello",
            "vscode://file/tmp/run.sh",
            "terminal:ls",
            // Windows handlers that open settings, run searches or start programs.
            "ms-settings:",
            "ms-settings:display",
            "MS-Settings:privacy",
            "shell:startup",
            "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            "search-ms:query=x",
            "ms-msdt:/id PCWDiagnostic",
            "ms-officecmd:x",
            "microsoft-edge:https://example.org",
            "calculator:",
            "cmd:whoami",
            "notepad:C:\\Windows\\win.ini",
            "Notes: the draft",
            "wsl.localhost:x",
        ] {
            assert_eq!(pc.resolve(name), Err(OpenError::Scheme), "{name}");
        }
        assert!(pc.asked_nothing(), "a refused scheme asks the PC nothing");
    }

    #[test]
    fn links_that_are_not_plain_addresses_are_invalid() {
        let pc = pc();
        let long = format!("https://example.org/{}", "a".repeat(200));
        for name in [
            // No host, a user name, a password.
            "https://",
            "https:///missing",
            "https:example.org",
            "http://user@example.com",
            "https://user:secret@example.org",
            "https://@example.org",
            // Ports.
            "https://example.org:0",
            "https://example.org:65536",
            "https://example.org:",
            "https://example.org:80a",
            "https://example.org:000080",
            // Hosts.
            "https://exa%6dple.org",
            "https://[1.2.3.4]/",
            "https://[::1/",
            "https://x[::1]/",
            "https://[::1]x/",
            "https://-example.org",
            "https://example..org",
            "https://.example.org",
            "https://example.org/a[0]",
            // Characters that could end the address on a command line, or hide it.
            "https://a b",
            "https://example.org/a b",
            "https://example.org/\"x",
            "https://example.org/<x>",
            "https://example.org/a^b",
            "https://example.org/a|b",
            "https://example.org/a`b",
            "http:\\\\example.com",
            "https://example.org\\@example.com",
            "https://example.org/é",
            "https://exаmple.org",
            // Escapes: broken ones, bytes that are not text, invisible text.
            "https://example.org/%zz",
            "https://example.org/%4",
            "https://example.org/%",
            "https://example.com/%00",
            "https://example.org/%0D%0A",
            "https://example.org/%FF",
            "https://example.org/%E2%80%AEfdp.exe",
            "https://example.org/%E2%80%8B",
            "https://example.org/%C2%A0",
            // Mail: one plain address, only subject and body.
            "mailto:",
            "mailto:a",
            "mailto://a@example.org",
            "mailto:a@example.org#x",
            "mailto:a@example.org?cc=b@example.org",
            "mailto:a@example.org?bcc=b@example.org",
            "mailto:a@example.com?attach=example",
            "mailto:a@example.org?subject",
            "mailto:a@example.org?",
            "mailto:a@example.org?subject=x&",
            "mailto:a@example.com?subject=x%0Aheader",
            "mailto:a,b@example.org",
            "mailto:a@example.org,b@example.org",
            "mailto:a@example.org;b@example.org",
            "mailto:a%40example.org",
            "mailto:a@b@example.org",
            &long,
        ] {
            assert_eq!(pc.resolve(name), Err(OpenError::InvalidUrl), "{name}");
        }
        assert!(pc.asked_nothing());
    }

    #[test]
    fn a_link_is_at_most_the_open_limit() {
        let pc = pc();
        let at_limit = format!("https://example.org/{}", "a".repeat(MAX_CHARS - 20));
        assert_eq!(at_limit.len(), MAX_CHARS);
        assert_eq!(pc.resolve(&at_limit), Ok(OpenTarget::Link(at_limit.clone())));
        assert_eq!(pc.resolve(&format!("{at_limit}a")), Err(OpenError::InvalidUrl));
        // A refused scheme says so at any length.
        assert_eq!(
            pc.resolve(&format!("file:///{}", "a".repeat(300))),
            Err(OpenError::Scheme)
        );
    }

    // ------------------------------------------------------------ paths

    #[test]
    fn a_drive_path_is_a_folder_never_a_scheme() {
        let pc = pc();
        assert_eq!(pc.resolve(r"C:\Windows"), folder_of(r"C:\Windows"));
        assert_eq!(
            pc.resolve(r"c:\Windows\"),
            folder_of(r"C:\Windows"),
            "drive letter and slash normalized"
        );
        assert_eq!(pc.resolve("C:/Windows"), folder_of(r"C:\Windows"));
        assert_eq!(pc.resolve(r"C:\\Windows\\"), folder_of(r"C:\Windows"));
        assert_eq!(pc.resolve(r"C:\"), folder_of(r"C:\"));
        assert_eq!(
            pc.resolve("C:"),
            folder_of(r"C:\"),
            "the drive itself, not the current folder on it"
        );
        assert_eq!(pc.resolve(r"D:\Datos"), folder_of(r"D:\Datos"));
        assert_eq!(pc.resolve(r"E:\"), NOT_FOUND, "no such drive");
        assert_eq!(pc.app_asks.get(), 0, "a path is never looked up as an app");
    }

    #[test]
    fn a_path_is_only_ever_an_existing_folder() {
        let mut pc = pc();
        // Programs and files exist on a real PC; here they are simply not folders.
        pc.app_paths.push(("cmd", r"C:\Windows\System32\cmd.exe"));
        for name in [
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows\notepad.exe",
            r"C:\Windows\win.ini",
            r"C:\Homes\me\Desktop\run.bat",
            r"C:\Homes\me\Desktop\Informe.lnk",
            r"C:\Missing",
            // Drive-relative: Windows would read it against a hidden current folder.
            "C:Windows",
            "C:cmd.exe",
            "c:..",
            // A stream, a wildcard, a part Windows would silently rewrite.
            r"C:\Windows:stream",
            r"C:\Win*",
            r"C:\Windows?",
            r"C:\Windows.",
            r"C:\Windows \",
            r"C:\Windows\. \",
        ] {
            assert_eq!(pc.resolve(name), NOT_FOUND, "{name}");
        }
        assert_eq!(pc.app_asks.get(), 0);
    }

    #[test]
    fn network_and_device_paths_are_refused_before_the_file_system_is_asked() {
        let pc = pc();
        for name in [
            r"\\server\share",
            r"\\server\share\folder",
            r"\\192.0.2.7\c$",
            r"\\localhost\c$\Windows",
            "//server/share",
            r"\\?\C:\Windows",
            r"\\.\C:\Windows",
            r"\\?\UNC\server\share",
            r"\\wsl.localhost\Ubuntu",
            r"\Windows",
            "/Windows",
            "/c/Windows",
        ] {
            assert_eq!(pc.resolve(name), NOT_FOUND, "{name}");
        }
        assert!(pc.asked_nothing(), "no name can make this PC call a server");
    }

    #[test]
    fn dot_dot_is_resolved_and_may_not_leave_the_drive() {
        let pc = pc();
        assert_eq!(pc.resolve(r"C:\Windows\..\Homes\.\me"), folder_of(HOME));
        assert_eq!(pc.resolve(r"C:\Windows\.."), folder_of(r"C:\"));
        assert_eq!(pc.resolve(r"~\Downloads\..\Desktop"), folder_of(r"C:\Homes\me\Desktop"));
        assert_eq!(pc.resolve(r"~\..\.."), folder_of(r"C:\"));
        assert_eq!(pc.resolve(r"~\Projects\..\..\..\Windows"), folder_of(r"C:\Windows"));
        assert_eq!(pc.resolve(r"~\..\..\.."), NOT_FOUND, "above the drive");
        assert_eq!(pc.resolve(r"C:\.."), NOT_FOUND);
        assert_eq!(pc.resolve(r"C:\Windows\..\..\Windows"), NOT_FOUND);
        assert_eq!(
            pc.resolve(r"~\Projects\..\..\..\etc"),
            NOT_FOUND,
            "resolved, and not a folder"
        );
    }

    #[test]
    fn tilde_is_the_home_folder() {
        let pc = pc();
        assert_eq!(pc.resolve("~"), folder_of(HOME));
        assert_eq!(pc.resolve(r"~\Projects"), folder_of(r"C:\Homes\me\Projects"));
        assert_eq!(pc.resolve("~/Projects"), folder_of(r"C:\Homes\me\Projects"));
        assert_eq!(pc.resolve(r"~\"), folder_of(HOME));
        assert_eq!(pc.resolve("~someone"), NOT_FOUND);
        assert_eq!(pc.resolve(r"~\Desktop\run.bat"), NOT_FOUND);
        assert_eq!(pc.resolve("~~"), NOT_FOUND);
        assert_eq!(pc.app_asks.get(), 0);
    }

    #[test]
    fn a_home_folder_on_a_server_opens_nothing() {
        let never = |_: &Path| -> bool { panic!("a network home must not be asked about") };
        let look = Lookups {
            home: Path::new(r"\\server\homes\me"),
            is_folder: &never,
            known_folder: &|_| Some(PathBuf::from(r"\\server\homes\me\Documents")),
            shortcuts: &Vec::new,
            store_apps: &Vec::new,
            app_path: &|_| None,
        };
        for name in ["~", r"~\Documents", "home", "documents", "downloads", "file explorer"] {
            assert_eq!(resolve(name, &look), NOT_FOUND, "{name}");
        }
    }

    // ------------------------------------------------------------ spoken folders

    #[test]
    fn spoken_folder_names_in_english_and_spanish() {
        let pc = pc();
        for (names, path) in [
            (&["home", "Home", "home folder", "inicio", "Carpeta personal"][..], HOME),
            (
                &["desktop", "Desktop", "ESCRITORIO", " escritorio "][..],
                r"C:\Homes\me\Desktop",
            ),
            (
                &["documents", "Documentos", "documents folder"][..],
                r"C:\Homes\me\Documents",
            ),
            (
                &[
                    "downloads",
                    "Descargas",
                    "carpeta de descargas",
                    "Downloads folder",
                    "carpeta descargas",
                ][..],
                r"C:\Homes\me\Downloads",
            ),
            (
                &["pictures", "imágenes", "imagenes", "Imágenes", "fotos", "IMÁGENES"][..],
                r"C:\Homes\me\Pictures",
            ),
            (&["music", "música", "musica", "Música"][..], r"C:\Homes\me\Music"),
            (
                &["videos", "vídeos", "Videos", "movies", "carpeta de vídeos"][..],
                r"C:\Homes\me\Videos",
            ),
        ] {
            for name in names {
                assert_eq!(pc.resolve(name), folder_of(path), "{name}");
            }
        }
        assert_eq!(pc.app_asks.get(), 0, "a folder name needs no app list");
    }

    #[test]
    fn a_profile_folder_is_where_windows_says_it_is() {
        // OneDrive moved Desktop and Documents; Downloads stays under home.
        let mut pc = pc();
        pc.known = vec![
            (KnownFolder::Desktop, r"C:\Homes\me\OneDrive\Desktop"),
            (KnownFolder::Documents, r"C:\Homes\me\OneDrive\Documents"),
        ];
        pc.folders.push(r"C:\Homes\me\OneDrive\Desktop");
        assert_eq!(pc.resolve("escritorio"), folder_of(r"C:\Homes\me\OneDrive\Desktop"));
        assert_eq!(pc.resolve("downloads"), folder_of(r"C:\Homes\me\Downloads"));
        // Where Windows says it is does not exist: not the stale folder under home.
        assert_eq!(pc.resolve("documents"), NOT_FOUND);
    }

    #[test]
    fn a_missing_spoken_folder_may_still_be_an_app() {
        let mut pc = pc();
        pc.folders.retain(|f| !f.ends_with("Music"));
        pc.store.push(("Music", "Contoso.Music_abcdefghjkmnp!App"));
        assert_eq!(pc.resolve("music"), store("Contoso.Music_abcdefghjkmnp!App"));
        pc.folders.push(r"C:\Homes\me\Music");
        assert_eq!(pc.resolve("music"), folder_of(r"C:\Homes\me\Music"), "the folder wins");
    }

    // ------------------------------------------------------------ apps

    #[test]
    fn an_exact_start_menu_name_wins() {
        let pc = pc();
        assert_eq!(pc.resolve("Word"), shortcut("Word.lnk"));
        assert_eq!(pc.resolve("word"), shortcut("Word.lnk"), "never WordPad");
        assert_eq!(pc.resolve("  WORD  "), shortcut("Word.lnk"));
        assert_eq!(pc.resolve("google chrome"), shortcut("Google Chrome.lnk"));
        assert_eq!(pc.resolve("Google   Chrome"), shortcut("Google Chrome.lnk"));
        assert_eq!(pc.resolve("Word.lnk"), shortcut("Word.lnk"));
        assert_eq!(pc.resolve("word.exe"), shortcut("Word.lnk"));
        assert_eq!(pc.resolve("Node.js"), shortcut(r"Node.js\Node.js.lnk"));
        assert_eq!(pc.resolve("Docker Desktop"), shortcut("Docker Desktop.lnk"));
    }

    #[test]
    fn a_shortcut_answers_to_its_file_name_and_to_the_name_start_shows() {
        let pc = pc();
        let task_manager = shortcut(r"System Tools\Task Manager.lnk");
        assert_eq!(pc.resolve("Task Manager"), task_manager);
        assert_eq!(pc.resolve("Administrador de tareas"), task_manager);
        assert_eq!(pc.resolve("administrador de tareas"), task_manager);
        // Two names of one shortcut are one app, not a tie.
        assert_eq!(pc.resolve("tareas"), task_manager);
    }

    #[test]
    fn store_apps_open_by_their_start_name() {
        let pc = pc();
        assert_eq!(
            pc.resolve("WhatsApp"),
            store("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App")
        );
        assert_eq!(
            pc.resolve("whatsapp"),
            store("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App")
        );
        assert_eq!(
            pc.resolve("Spotify"),
            store("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify")
        );
        assert_eq!(pc.resolve("Calculadora"), store(CALCULATOR));
        assert_eq!(pc.resolve("Bloc de notas"), store(NOTEPAD));
        assert_eq!(pc.resolve("Paint"), store("Microsoft.Paint_8wekyb3d8bbwe!App"));
    }

    #[test]
    fn a_shortcut_wins_over_a_store_app_of_the_same_name() {
        let mut pc = pc();
        pc.store.push(("Word", "Contoso.Word_abcdefghjkmnp!App"));
        assert_eq!(pc.resolve("word"), shortcut("Word.lnk"));
    }

    #[test]
    fn well_known_apps_answer_in_english_and_spanish() {
        let pc = pc();
        for name in ["notepad", "Notepad", "notepad.exe", "bloc de notas", "Bloc de Notas"] {
            assert_eq!(pc.resolve(name), store(NOTEPAD), "{name}");
        }
        for name in [
            "calculator",
            "Calculator",
            "calc",
            "calc.exe",
            "calculadora",
            "Calculadora",
        ] {
            assert_eq!(pc.resolve(name), store(CALCULATOR), "{name}");
        }
        for name in [
            "settings",
            "Settings",
            "configuración",
            "configuracion",
            "Configuración",
            "ajustes",
        ] {
            assert_eq!(pc.resolve(name), store(SETTINGS_AUMID), "{name}");
        }
        let explorer = Ok(OpenTarget::App(PathBuf::from(
            r"C:\Homes\me\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\File Explorer.lnk",
        )));
        for name in [
            "file explorer",
            "File Explorer",
            "explorer",
            "explorador de archivos",
            "explorador",
        ] {
            assert_eq!(pc.resolve(name), explorer, "{name}");
        }
        assert_eq!(
            pc.resolve("administrador de tareas"),
            shortcut(r"System Tools\Task Manager.lnk")
        );
        assert_eq!(pc.resolve("vscode"), pc.resolve("Visual Studio Code"));
        assert!(pc.resolve("vs code").is_ok());
        assert_eq!(pc.resolve("microsoft word"), shortcut("Word.lnk"));
        assert_eq!(pc.resolve("mspaint"), store("Microsoft.Paint_8wekyb3d8bbwe!App"));
    }

    #[test]
    fn well_known_apps_on_an_english_pc() {
        let pc = Pc {
            folders: vec![HOME],
            shortcuts: vec![(
                "Notepad",
                r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Accessories\Notepad.lnk",
            )],
            store: vec![("Calculator", CALCULATOR), ("Settings", SETTINGS_AUMID)],
            ..Default::default()
        };
        assert_eq!(pc.resolve("bloc de notas"), shortcut(r"Accessories\Notepad.lnk"));
        assert_eq!(pc.resolve("notepad"), shortcut(r"Accessories\Notepad.lnk"));
        assert_eq!(pc.resolve("calculadora"), store(CALCULATOR));
        assert_eq!(pc.resolve("configuración"), store(SETTINGS_AUMID));
    }

    #[test]
    fn settings_and_explorer_open_even_when_start_does_not_list_them() {
        // No Start menu at all (the shell could not be read, another language).
        let bare = Pc {
            folders: vec![HOME],
            ..Default::default()
        };
        for name in ["settings", "configuración", "ajustes"] {
            assert_eq!(bare.resolve(name), store(SETTINGS_AUMID), "{name}");
        }
        for name in ["file explorer", "explorador de archivos", "explorador"] {
            assert_eq!(
                bare.resolve(name),
                folder_of(HOME),
                "{name}: an Explorer window on home"
            );
        }
        // The other well-known names have no fallback.
        for name in ["notepad", "calculadora", "paint", "word", "navegador", "browser"] {
            assert_eq!(bare.resolve(name), NOT_FOUND, "{name}");
        }
    }

    #[test]
    fn the_settings_scheme_is_never_accepted_from_the_brain() {
        let pc = pc();
        for name in ["ms-settings:", "ms-settings:display", "ms-settings:windowsupdate"] {
            assert_eq!(pc.resolve(name), Err(OpenError::Scheme), "{name}");
        }
        // The app is reached by name only, with nothing after it.
        assert_eq!(pc.resolve("settings"), store(SETTINGS_AUMID));
    }

    #[test]
    fn app_paths_come_after_exact_names() {
        let pc = pc();
        let powershell = Ok(OpenTarget::App(PathBuf::from(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.exe",
        )));
        assert_eq!(pc.resolve("powershell"), powershell);
        assert_eq!(pc.resolve("PowerShell.exe"), powershell);
        // "chrome" is a well-known name: the shortcut "Google Chrome" is an
        // exact name for it, so App Paths is not needed.
        assert_eq!(pc.resolve("chrome"), shortcut("Google Chrome.lnk"));
        assert_eq!(pc.resolve("chrome.exe"), shortcut("Google Chrome.lnk"));
        let mut pc = pc;
        pc.shortcuts.retain(|(name, _)| !name.contains("Chrome"));
        assert_eq!(
            pc.resolve("chrome"),
            Ok(OpenTarget::App(PathBuf::from(
                r"C:\Program Files\Google\Chrome\Application\chrome.exe"
            )))
        );
    }

    #[test]
    fn an_app_paths_value_must_be_a_program_on_a_local_drive() {
        for (value, path) in [
            (r"C:\Tools\tool.exe", Some(r"C:\Tools\tool.exe")),
            (
                r#""C:\Program Files\Tool\Tool.EXE""#,
                Some(r"C:\Program Files\Tool\Tool.EXE"),
            ),
            (r"  c:/Tools/tool.exe ", Some(r"C:\Tools\tool.exe")),
            (r"C:\Tools\..\Tools\tool.exe", Some(r"C:\Tools\tool.exe")),
            ("", None),
            ("tool.exe", None),
            (r"C:\Tools\tool.dll", None),
            (r"C:\Tools\tool.exe -flag", None),
            (r#""C:\Tools\tool.exe" -flag"#, None),
            (r"C:\Tools\tool.bat", None),
            (r"C:\Tools\tool.cmd", None),
            (r"C:\Tools\.exe", None),
            (r"C:\.exe", None),
            (r"\\server\share\tool.exe", None),
            (r"%ProgramFiles%\Tool\tool.exe", None),
            (r"C:\Tools\tool.exe:stream.exe", None),
        ] {
            assert_eq!(exe_path(value), path.map(PathBuf::from), "{value}");
        }
        // Whatever the registry holds, the resolver only returns a program.
        let mut pc = pc();
        pc.app_paths = vec![
            ("one", r"\\server\share\one.exe"),
            ("two", r"C:\Tools\two.bat"),
            ("three", r"C:\Tools\three.exe -run"),
            ("four", "four.exe"),
        ];
        for name in ["one", "two", "three", "four"] {
            assert_eq!(pc.resolve(name), NOT_FOUND, "{name}");
        }
    }

    #[test]
    fn a_name_is_found_as_whole_words_and_the_shortest_wins() {
        let pc = pc();
        assert_eq!(pc.resolve("docker"), shortcut("Docker Desktop.lnk"));
        assert_eq!(pc.resolve("desktop docker"), NOT_FOUND, "the words in their order");
        assert_eq!(pc.resolve("remote desktop"), shortcut("Chrome Remote Desktop.lnk"));
        assert_eq!(
            pc.resolve("node"),
            shortcut(r"Node.js\Node.js.lnk"),
            "never its uninstaller"
        );
        assert_eq!(pc.resolve("studio code"), pc.resolve("Visual Studio Code"));
        // Part of a word is not the word.
        assert_eq!(pc.resolve("pad"), NOT_FOUND);
        assert_eq!(pc.resolve("wor"), NOT_FOUND);
        assert_eq!(pc.resolve("whats"), NOT_FOUND);
        // Store apps are found the same way.
        assert_eq!(pc.resolve("bloc"), store(NOTEPAD));
        // One letter is not a name to search for.
        let mut pc = pc;
        pc.shortcuts.push((
            "R 4.5",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\R 4.5.lnk",
        ));
        assert_eq!(pc.resolve("r"), NOT_FOUND);
        assert_eq!(pc.resolve("R 4.5"), shortcut("R 4.5.lnk"));
    }

    #[test]
    fn two_apps_with_names_of_the_same_length_resolve_to_nothing() {
        let pc = pc();
        // "Visual Studio Code" and "Visual Studio 2022": 18 characters each.
        assert_eq!(pc.resolve("visual studio"), NOT_FOUND);
        // "Git CMD" and "Git GUI" tie; "Git Bash" is longer.
        assert_eq!(pc.resolve("git"), NOT_FOUND);
        assert_eq!(pc.resolve("git bash"), shortcut(r"Git\Git Bash.lnk"));
        // A shorter name after a tie settles it.
        let mut pc = pc;
        pc.shortcuts.push((
            "Git UI",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Git\Git UI.lnk",
        ));
        assert_eq!(pc.resolve("git"), shortcut(r"Git\Git UI.lnk"));
    }

    #[test]
    fn two_names_of_one_shortcut_are_one_app_not_a_tie() {
        let one = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Sound Tool.lnk";
        let other = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Other Tool.lnk";
        let mut pc = Pc {
            // The file name and the translated name, both ten characters.
            shortcuts: vec![("Sound Tool", one), ("Audio Tool", one)],
            ..Default::default()
        };
        assert_eq!(pc.resolve("tool"), shortcut("Sound Tool.lnk"));
        // Another app with a name of that length: now it is a real tie.
        pc.shortcuts.push(("Other Tool", other));
        assert_eq!(pc.resolve("tool"), NOT_FOUND);
    }

    #[test]
    fn the_same_app_in_both_start_menus_is_not_a_tie() {
        let mut pc = pc();
        pc.shortcuts.push((
            "Docker Desktop",
            r"C:\Homes\me\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Docker Desktop.lnk",
        ));
        assert_eq!(
            pc.resolve("docker"),
            shortcut("Docker Desktop.lnk"),
            "the first one listed"
        );
        assert_eq!(pc.resolve("Docker Desktop"), shortcut("Docker Desktop.lnk"));
    }

    #[test]
    fn uninstallers_help_and_readme_entries_are_never_opened() {
        for name in [
            "Uninstall Node.js",
            "Desinstalar Programa",
            "Programa - Desinstalador",
            "README",
            "Readme.txt",
            "Tool Help",
            "Ayuda de Programa",
            "Obtener ayuda",
            "Tool Website",
            "Sitio web de Programa",
            "Git Release Notes",
            "Node.js documentation",
            "Documentación de Programa",
            "Git FAQs (Frequently Asked Questions)",
        ] {
            assert!(!launchable_name(name), "{name}");
        }
        // "Docs" is how Google Docs installs itself: only clear cases are left out.
        for name in ["Node.js", "HelpNDoc", "Docs", "Word", "Bloc de notas", "Ayudante"] {
            assert!(launchable_name(name), "{name}");
        }
        let pc = pc();
        assert_eq!(pc.resolve("Uninstall Node.js"), NOT_FOUND);
        assert_eq!(pc.resolve("uninstall"), NOT_FOUND);
        assert_eq!(pc.resolve("Obtener ayuda"), NOT_FOUND);
        assert_eq!(pc.resolve("ayuda"), NOT_FOUND);
        // An App Paths entry is not a way around it.
        let mut pc = pc;
        pc.app_paths.push(("uninstall", r"C:\Tools\uninstall.exe"));
        assert_eq!(pc.resolve("uninstall"), NOT_FOUND);
        assert_eq!(pc.app_asks.get(), 0, "such a name is never looked up");
    }

    #[test]
    fn names_with_separators_or_command_characters_are_never_looked_up() {
        let mut pc = pc();
        // Entries that would match if the name were looked up.
        pc.shortcuts.push(("a&b", r"C:\ProgramData\x\a&b.lnk"));
        pc.app_paths.push(("x", r"C:\Tools\x.exe"));
        for name in [
            // Separators: an app name is never a path.
            r"Git\Git Bash",
            "Git/Git Bash",
            r"..\..\Windows\System32\cmd",
            r"System Tools\Task Manager.lnk",
            r".\Word",
            // Quoting and command characters.
            "a&b",
            "word & calc",
            "word | calc",
            "word\" /safe \"",
            "word > out.txt",
            "word < in.txt",
            "word ^ x",
            "%COMSPEC%",
            "%windir%\\system32\\cmd.exe",
            "%USERPROFILE%",
            "x%20y",
            // Wildcards and a colon that is not a scheme.
            "wor*",
            "wor?",
            "my app: x",
            "3d: viewer",
            // Nothing to look up.
            "",
            "   ",
            ".",
            "..",
            "...",
            ".exe",
            "++",
            "-",
        ] {
            assert_eq!(pc.resolve(name), NOT_FOUND, "{name:?}");
        }
        assert!(pc.asked_nothing(), "none of them reaches a lookup");
    }

    #[test]
    fn control_characters_and_overlong_names_are_refused() {
        let pc = pc();
        for name in [
            "word\0",
            "wo\0rd",
            "word\nnotepad",
            "wo\rrd",
            "word\tx",
            "word\u{1b}[0m",
            "word\u{7f}",
            "word\u{85}x",
            "C:\\Windows\0",
            "C:\\Win\ndows",
            "~\0",
            "downloads\0",
        ] {
            assert_eq!(pc.resolve(name), NOT_FOUND, "{name:?}");
        }
        // In a link they make the link invalid; in another scheme, still refused.
        assert_eq!(pc.resolve("https://example.org/\nx"), Err(OpenError::InvalidUrl));
        assert_eq!(pc.resolve("https://example.org/\0"), Err(OpenError::InvalidUrl));
        assert_eq!(pc.resolve("file:///C:/\0"), Err(OpenError::Scheme));
        assert_eq!(pc.resolve(&"a".repeat(MAX_CHARS + 1)), NOT_FOUND);
        assert_eq!(pc.resolve(&format!(r"C:\{}", "a".repeat(MAX_CHARS))), NOT_FOUND);
        // White space around a name is not part of it.
        assert!(pc.asked_nothing());
        assert_eq!(pc.resolve(" word\r\n"), shortcut("Word.lnk"));
    }

    #[test]
    fn only_lnk_shortcuts_on_a_local_drive_and_store_identities_are_listed() {
        let pc = Pc {
            folders: vec![HOME],
            shortcuts: vec![
                (
                    "Script",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Script.bat",
                ),
                ("Link", r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Link.url"),
                (
                    "Program",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Program.exe",
                ),
                ("Remote", r"\\server\start\Remote.lnk"),
                ("Relative", r"Programs\Relative.lnk"),
                ("Hidden", r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\.lnk"),
                (
                    "Good.lnk",
                    r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Good.LNK",
                ),
            ],
            store: vec![
                // What `shell:AppsFolder` lists for desktop programs: never launched from here.
                ("ByPath", r"C:\Tools\bypath.exe"),
                ("ByGuid", r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\cmd.exe"),
                ("ByUrl", "https://example.org/faq"),
                ("ByName", "Chrome"),
                ("Dotted", "Microsoft.Office.EXCEL.EXE.15"),
                ("Injected", r"Contoso.App_abcdefghjkmnp!App\..\..\x"),
                ("Spaced", "Contoso.App_abcdefghjkmnp!App -flag"),
                ("ShortPublisher", "Contoso.App_abc!App"),
                ("Real", "Contoso.App_abcdefghjkmnp!App"),
            ],
            ..Default::default()
        };
        for name in [
            "Script",
            "Link",
            "Program",
            "Remote",
            "Relative",
            "Hidden",
            "ByPath",
            "ByGuid",
            "ByUrl",
            "ByName",
            "Dotted",
            "Injected",
            "Spaced",
            "ShortPublisher",
        ] {
            assert_eq!(pc.resolve(name), NOT_FOUND, "{name}");
        }
        assert_eq!(pc.resolve("Good"), shortcut("Good.LNK"));
        assert_eq!(pc.resolve("Real"), store("Contoso.App_abcdefghjkmnp!App"));
    }

    #[test]
    fn store_identities() {
        for id in [
            NOTEPAD,
            CALCULATOR,
            SETTINGS_AUMID,
            "MSTeams_8wekyb3d8bbwe!MSTeams",
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            "NVIDIACorp.NVIDIAControlPanel_56jybvy8sckqj!NVIDIACorp.NVIDIAControlPanel",
            "AdvancedMicroDevicesInc-2.AMDRadeonSoftware_0a9344xs7nr4m!AMDRadeonsoftwareUWP",
        ] {
            assert!(is_packaged_aumid(id), "{id}");
        }
        for id in [
            "",
            "!",
            "App",
            "Chrome",
            "Microsoft.Windows.Explorer",
            "_8wekyb3d8bbwe!App",
            "Contoso.App_8wekyb3d8bbwe!",
            "Contoso.App_8wekyb3d8bbwe",
            "Contoso App_8wekyb3d8bbwe!App",
            "Contoso.App_8wekyb3d8bbwe!App!Other",
            r"Contoso.App_8wekyb3d8bbwe!App\x",
            "Contoso.App_8wekyb3d8bbwe!App x",
            "Contoso.App_8wekyb3d8bbw!App",
            "Contoso.App_8wekyb3d8bbwee!App",
            r"..\..\Windows_8wekyb3d8bbwe!App",
        ] {
            assert!(!is_packaged_aumid(id), "{id}");
        }
    }

    #[test]
    fn folding_and_words() {
        assert_eq!(fold("  Configuración   de  Windows "), "configuracion de windows");
        assert_eq!(fold("MÚSICA"), "musica");
        assert_eq!(fold("Imagenes\u{301}"), "imagenes", "a combining accent");
        assert_eq!(fold("Año"), "año", "ñ is a letter of its own");
        assert_eq!(words("python 3.14 (64-bit)"), ["python", "3", "14", "64", "bit"]);
        assert_eq!(words("notepad++"), ["notepad"]);
        assert!(words(" - ").is_empty());
    }

    // ------------------------------------------------------------ launch strings

    #[test]
    fn what_the_shell_is_handed() {
        let hand = |t: OpenTarget| shell_target(&t);
        assert_eq!(
            hand(OpenTarget::Folder(PathBuf::from(r"C:\Homes\me\Downloads"))),
            Some((r"C:\Homes\me\Downloads\".to_string(), None)),
            "a trailing backslash: a folder, never a program of that name"
        );
        assert_eq!(
            hand(OpenTarget::Folder(PathBuf::from(r"C:\"))),
            Some((r"C:\".to_string(), None))
        );
        assert_eq!(
            hand(OpenTarget::App(PathBuf::from(r"C:\ProgramData\Start\Word.lnk"))),
            Some((r"C:\ProgramData\Start\Word.lnk".to_string(), None))
        );
        assert_eq!(
            hand(OpenTarget::App(PathBuf::from(r"C:\Program Files\Tool\tool.exe"))),
            Some((
                r"C:\Program Files\Tool\tool.exe".to_string(),
                Some(r"C:\Program Files\Tool".to_string())
            )),
            "a program starts in its own folder"
        );
        assert_eq!(
            hand(OpenTarget::App(PathBuf::from(r"C:\tool.exe"))),
            Some((r"C:\tool.exe".to_string(), Some(r"C:\".to_string())))
        );
        assert_eq!(
            hand(OpenTarget::Aumid(NOTEPAD.to_string())),
            Some((format!(r"shell:AppsFolder\{NOTEPAD}"), None))
        );
        assert_eq!(
            hand(OpenTarget::Link("https://example.org/a?b=c".to_string())),
            Some(("https://example.org/a?b=c".to_string(), None))
        );
    }

    #[test]
    fn a_target_the_resolver_could_not_return_is_never_handed_to_the_shell() {
        for target in [
            OpenTarget::Folder(PathBuf::from(r"\\server\share")),
            OpenTarget::Folder(PathBuf::from(r"C:\Windows\..\Windows")),
            OpenTarget::Folder(PathBuf::from("Downloads")),
            OpenTarget::Folder(PathBuf::from(r"c:\Windows")),
            OpenTarget::App(PathBuf::from(r"C:\Windows\System32\run.bat")),
            OpenTarget::App(PathBuf::from(r"C:\Windows\System32\cmd.exe /c x")),
            OpenTarget::App(PathBuf::from(r"\\server\share\tool.exe")),
            OpenTarget::App(PathBuf::from("cmd.exe")),
            OpenTarget::App(PathBuf::from(r"C:\Windows")),
            OpenTarget::Aumid("Chrome".to_string()),
            OpenTarget::Aumid(r"Contoso.App_abcdefghjkmnp!App\..\x".to_string()),
            OpenTarget::Link("ms-settings:display".to_string()),
            OpenTarget::Link("file:///C:/Windows/System32/cmd.exe".to_string()),
            OpenTarget::Link("https://example.org/a b".to_string()),
            OpenTarget::Link("HTTPS://example.org".to_string()),
            OpenTarget::Link(r"C:\Windows".to_string()),
            OpenTarget::Link("notepad".to_string()),
        ] {
            assert_eq!(shell_target(&target), None, "{target:?}");
        }
    }

    #[test]
    fn every_resolved_target_can_be_handed_to_the_shell() {
        let pc = pc();
        for name in [
            "downloads",
            "~",
            r"C:\",
            "C:",
            r"C:\Windows",
            "word",
            "chrome",
            "powershell",
            "notepad",
            "settings",
            "whatsapp",
            "docker",
            "https://example.org/a?b=c#d",
            "HTTP://example.org:8080",
            "mailto:a@example.org?subject=Hi",
        ] {
            let target = pc.resolve(name).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert!(shell_target(&target).is_some(), "{name}: {target:?}");
        }
    }

    #[test]
    fn shell_errors_in_words() {
        assert_eq!(shell_error(2), "file not found");
        assert_eq!(shell_error(5), "access denied");
        assert_eq!(shell_error(31), "no app is associated with it");
        assert_eq!(shell_error(0), "out of memory");
        assert_eq!(shell_error(17), "shell error 17");
    }
}
