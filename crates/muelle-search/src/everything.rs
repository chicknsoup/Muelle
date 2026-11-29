//! Pure-Rust IPC client for Voidtools Everything (1.4 and 1.5a).
//!
//! Talks directly to Everything's hidden notification window using the
//! documented `WM_COPYDATA` (`EVERYTHING_IPC_COPYDATA_QUERY2W`) protocol so
//! Muelle stays a single self-contained executable with no external DLL.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EnumWindows, FindWindowW, GetClassNameW, MSG, MSGFLT_ALLOW, PM_REMOVE, PeekMessageW,
    PostMessageW, RegisterClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, TranslateMessage,
    WM_COPYDATA, WNDCLASSW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::index::Options;
use crate::search::{Entry, Kind};

const IPC_COPYDATA_QUERY2W: usize = 18;
const IPC_SORT_NAME_ASCENDING: u32 = 1;
const IPC_QUERY2_REQUEST_FULL_PATH_AND_NAME: u32 = 0x0000_0004;
const IPC_FOLDER: u32 = 0x0000_0001;
const REPLY_TAG: u32 = 0x4D55_454C; // "MUEL"
const MAX_RESULTS: u32 = 64;
const SEND_TIMEOUT_MS: u32 = 800;
const REPLY_TIMEOUT: Duration = Duration::from_millis(500);

pub struct Request {
    pub id: u64,
    pub query: String,
    pub options: Options,
}

pub struct Response {
    pub id: u64,
    /// `None` means Everything is not running / unreachable (fall back to built-in index).
    pub entries: Option<Vec<Entry>>,
}

static LOGGED_ERROR: AtomicBool = AtomicBool::new(false);

fn log_once(msg: &str) {
    if !LOGGED_ERROR.swap(true, Ordering::Relaxed) {
        muelle_shell::log::line(msg);
    }
}

unsafe extern "system" fn enum_everything_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut buf = [0u16; 96];
    // SAFETY: Read-only class name query into stack buffer.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    if len > 0 {
        let name = String::from_utf16_lossy(&buf[..len]);
        if name.starts_with("EVERYTHING_TASKBAR_NOTIFICATION") {
            // SAFETY: `lparam` points to our local `Option<HWND>` on the stack.
            unsafe {
                *(lparam.0 as *mut Option<HWND>) = Some(hwnd);
            }
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// Finds Everything's IPC window (supports 1.4, 1.5a default `(1.5a)`,
/// and any custom named Everything instance).
fn find_everything_window() -> Option<HWND> {
    // SAFETY: Read-only window class lookup with static null-terminated names.
    unsafe {
        for class in [
            w!("EVERYTHING_TASKBAR_NOTIFICATION"),
            w!("EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)"),
        ] {
            if let Ok(hwnd) = FindWindowW(class, PCWSTR::null())
                && !hwnd.0.is_null()
            {
                return Some(hwnd);
            }
        }
        let mut found: Option<HWND> = None;
        let _ = EnumWindows(
            Some(enum_everything_proc),
            LPARAM((&raw mut found) as isize),
        );
        found
    }
}

/// Whether a running Everything instance is currently reachable via IPC.
#[must_use]
pub fn is_available() -> bool {
    find_everything_window().is_some()
}

/// Starts a background thread that answers Everything queries and posts
/// `notify` to `window` when each reply is ready.
pub fn spawn(window: HWND, notify: u32) -> (Sender<Request>, Receiver<Response>) {
    let (requests, incoming) = channel::<Request>();
    let (outgoing, responses) = channel();
    let target = window.0 as isize;
    std::thread::Builder::new()
        .name("muelle-everything".into())
        .spawn(move || worker_loop(target, notify, incoming, outgoing))
        .ok();
    (requests, responses)
}

thread_local! {
    static PENDING_REPLY: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn reply_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_COPYDATA && lparam.0 != 0 {
        // SAFETY: `lparam` points to a valid `COPYDATASTRUCT` for the duration of `WM_COPYDATA`.
        let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
        if cds.dwData == REPLY_TAG as usize && !cds.lpData.is_null() && cds.cbData > 0 {
            // SAFETY: `lpData` points to `cbData` readable bytes owned by the sender during this call.
            let bytes =
                unsafe { std::slice::from_raw_parts(cds.lpData.cast::<u8>(), cds.cbData as usize) };
            PENDING_REPLY.with(|slot| *slot.borrow_mut() = Some(bytes.to_vec()));
            return LRESULT(1);
        }
    }
    // SAFETY: Standard default forwarding for unhandled messages.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn create_reply_window() -> Option<HWND> {
    let class = w!("MuelleEverythingReply");
    // SAFETY: Registers a hidden top-level window on this worker thread (matching
    // Everything SDK's own `CreateWindow` + `ChangeWindowMessageFilterEx` setup so
    // `WM_COPYDATA` replies succeed across UIPI integrity levels).
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(reply_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            Default::default(),
            class,
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        Some(hwnd)
    }
}

fn worker_loop(
    notify_window: isize,
    notify_message: u32,
    incoming: Receiver<Request>,
    outgoing: Sender<Response>,
) {
    let Some(reply_hwnd) = create_reply_window() else {
        return;
    };
    while let Ok(mut request) = incoming.recv() {
        // Drain to the latest keystroke so rapid typing skips stale IPC calls.
        while let Ok(newer) = incoming.try_recv() {
            request = newer;
        }
        let entries = query_ipc(reply_hwnd, &request.query, &request.options, MAX_RESULTS);
        if outgoing
            .send(Response {
                id: request.id,
                entries,
            })
            .is_err()
        {
            break;
        }
        // SAFETY: Posts a notification to the main search window; ignored if closed.
        unsafe {
            let target = Some(HWND(notify_window as *mut _));
            let _ = PostMessageW(target, notify_message, WPARAM(0), LPARAM(0));
        }
    }
    // SAFETY: Releases the message-only window created by this worker thread.
    unsafe {
        let _ = DestroyWindow(reply_hwnd);
    }
}

/// Builds a packed `EVERYTHING_IPC_QUERY2W` payload buffer.
fn encode_query2w(reply_hwnd: u32, query: &str, max_results: u32) -> Vec<u8> {
    let utf16: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = Vec::with_capacity(28 + utf16.len() * 2);
    buf.extend_from_slice(&reply_hwnd.to_le_bytes());
    buf.extend_from_slice(&REPLY_TAG.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // search_flags
    buf.extend_from_slice(&0u32.to_le_bytes()); // offset
    buf.extend_from_slice(&max_results.to_le_bytes());
    buf.extend_from_slice(&IPC_QUERY2_REQUEST_FULL_PATH_AND_NAME.to_le_bytes());
    buf.extend_from_slice(&IPC_SORT_NAME_ASCENDING.to_le_bytes());
    for unit in utf16 {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parses an `EVERYTHING_IPC_LIST2` reply buffer into `Entry` items.
fn parse_list2(bytes: &[u8], options: &Options) -> Vec<Entry> {
    let Some(num_items) = read_u32(bytes, 4) else {
        return Vec::new();
    };
    let Some(request_flags) = read_u32(bytes, 12) else {
        return Vec::new();
    };
    if request_flags & IPC_QUERY2_REQUEST_FULL_PATH_AND_NAME == 0 {
        return Vec::new();
    }
    let count = (num_items as usize).min(MAX_RESULTS as usize);
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let item_pos = 20 + i * 8;
        let Some(flags) = read_u32(bytes, item_pos) else {
            break;
        };
        let Some(data_offset) = read_u32(bytes, item_pos + 4).map(|v| v as usize) else {
            break;
        };
        let Some(char_len) = read_u32(bytes, data_offset).map(|v| v as usize) else {
            continue;
        };
        let str_start = data_offset + 4;
        let Some(byte_len) = char_len.checked_mul(2) else {
            continue;
        };
        let Some(raw) = bytes.get(str_start..str_start + byte_len) else {
            continue;
        };
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        let path = String::from_utf16_lossy(&units);
        if path.is_empty() || options.excludes(&path) {
            continue;
        }
        let name = path.rsplit('\\').next().unwrap_or(&path);
        if name.is_empty() || (!options.hidden && name.starts_with('.')) {
            continue;
        }
        let kind = if flags & IPC_FOLDER != 0 {
            Kind::Folder
        } else {
            Kind::File
        };
        entries.push(Entry::new(kind, name.to_owned(), path));
    }
    entries
}

fn query_ipc(
    reply_hwnd: HWND,
    query: &str,
    options: &Options,
    max_results: u32,
) -> Option<Vec<Entry>> {
    let Some(everything) = find_everything_window() else {
        log_once("búsqueda everything: ventana IPC no encontrada");
        return None;
    };
    PENDING_REPLY.with(|slot| *slot.borrow_mut() = None);
    let mut payload = encode_query2w(reply_hwnd.0 as usize as u32, query, max_results);
    let cds = COPYDATASTRUCT {
        dwData: IPC_COPYDATA_QUERY2W,
        cbData: payload.len() as u32,
        lpData: payload.as_mut_ptr().cast(),
    };
    let mut result = 0usize;
    // SAFETY: `cds` and `payload` remain valid for the duration of `SendMessageTimeoutW`.
    let sent = unsafe {
        SendMessageTimeoutW(
            everything,
            WM_COPYDATA,
            WPARAM(reply_hwnd.0 as usize),
            LPARAM((&raw const cds) as isize),
            SMTO_ABORTIFHUNG,
            SEND_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    if sent.0 == 0 || result == 0 {
        log_once(&format!(
            "búsqueda everything: SendMessageTimeoutW falló (sent={}, result={result})",
            sent.0
        ));
        return None;
    }
    let deadline = Instant::now() + REPLY_TIMEOUT;
    loop {
        if let Some(bytes) = PENDING_REPLY.with(|slot| slot.borrow_mut().take()) {
            LOGGED_ERROR.store(false, Ordering::Relaxed);
            return Some(parse_list2(&bytes, options));
        }
        if Instant::now() >= deadline {
            log_once("búsqueda everything: tiempo de espera agotado para WM_COPYDATA");
            return None;
        }
        let mut msg = MSG::default();
        // SAFETY: Pumps this worker thread's own message queue to receive `WM_COPYDATA`.
        let had_message =
            unsafe { PeekMessageW(&mut msg, Some(reply_hwnd), 0, 0, PM_REMOVE).as_bool() };
        if had_message {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn build_list2(items: &[(bool, &str)]) -> Vec<u8> {
        let mut buf = Vec::new();
        let count = items.len() as u32;
        buf.extend_from_slice(&count.to_le_bytes()); // totitems
        buf.extend_from_slice(&count.to_le_bytes()); // numitems
        buf.extend_from_slice(&0u32.to_le_bytes()); // offset
        buf.extend_from_slice(&IPC_QUERY2_REQUEST_FULL_PATH_AND_NAME.to_le_bytes());
        buf.extend_from_slice(&IPC_SORT_NAME_ASCENDING.to_le_bytes());

        let header_end = 20 + items.len() * 8;
        let mut data = Vec::new();
        for &(is_folder, path) in items {
            let flags = if is_folder { IPC_FOLDER } else { 0 };
            let offset = (header_end + data.len()) as u32;
            buf.extend_from_slice(&flags.to_le_bytes());
            buf.extend_from_slice(&offset.to_le_bytes());
            let units: Vec<u16> = path.encode_utf16().collect();
            data.extend_from_slice(&(units.len() as u32).to_le_bytes());
            for u in units {
                data.extend_from_slice(&u.to_le_bytes());
            }
            data.extend_from_slice(&0u16.to_le_bytes());
        }
        buf.extend_from_slice(&data);
        buf
    }

    #[test]
    fn parses_folders_files_and_respects_exclusions() {
        let raw = build_list2(&[
            (true, r"C:\Work\Muelle"),
            (false, r"C:\Work\Muelle\Cargo.toml"),
            (false, r"C:\Secret\notes.txt"),
            (false, r"C:\Work\.env"),
        ]);
        let options = Options::from_parts(vec![], &[PathBuf::from(r"C:\Secret")], false);
        let parsed = parse_list2(&raw, &options);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].kind, Kind::Folder);
        assert_eq!(parsed[0].name, "Muelle");
        assert_eq!(parsed[0].target, r"C:\Work\Muelle");
        assert_eq!(parsed[1].kind, Kind::File);
        assert_eq!(parsed[1].name, "Cargo.toml");
    }

    #[test]
    #[ignore = "Queries the live Everything instance on this PC"]
    fn native_everything_ipc_returns_results() {
        let reply = create_reply_window().expect("reply window");
        let options = Options::default();
        let results = query_ipc(reply, "Cargo.toml", &options, 10);
        unsafe {
            let _ = DestroyWindow(reply);
        }
        let entries = results.expect("Everything should respond");
        assert!(
            !entries.is_empty(),
            "expected at least one Cargo.toml from Everything"
        );
    }
}
