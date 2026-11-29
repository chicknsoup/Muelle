//! Installed application catalog enumerated from `shell:AppsFolder`
//! (the same unified Win32 + Store/MSIX list as Windows Start → All apps).

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;

use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    UI::Shell::{
        BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
        KF_FLAG_DEFAULT, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
        SHGetKnownFolderItem, SHQueryUserNotificationState, SIGDN_NORMALDISPLAY,
        SIGDN_PARENTRELATIVEPARSING,
    },
};
use windows::core::{Interface, PWSTR};

/// One installed application entry suitable for a Start Menu / launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppCatalogEntry {
    pub name: String,
    /// Parsing name relative to `shell:AppsFolder` (AUMID for Store apps, or
    /// known-folder-relative path / generated ID for desktop apps).
    pub aumid: String,
    /// Launch target passed to `ShellExecuteW` (`shell:AppsFolder\<aumid>`).
    pub target: String,
    /// Resolved executable path when available (used for deduplication and
    /// "Open file location").
    pub exe_path: Option<String>,
}

/// Returns `true` when Windows reports an exclusive full-screen game,
/// presentation, or D3D full-screen app.
#[must_use]
pub fn is_fullscreen_notification_state() -> bool {
    // SAFETY: Read-only shell notification state query.
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|state| {
        matches!(
            state,
            QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
        )
    })
}

/// Returns the signed-in Windows user display name (falls back to `USERNAME`).
#[must_use]
pub fn current_user_name() -> String {
    std::env::var("USERNAME")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "User".to_owned())
}

struct ComGuard(bool);

impl ComGuard {
    fn init_sta() -> Self {
        // SAFETY: Standard STA COM initialization balanced in `Drop`.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok() && hr != RPC_E_CHANGED_MODE)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches the successful `CoInitializeEx` above on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// SAFETY: `raw` must be a non-null CoTaskMem-allocated UTF-16 string returned by Shell APIs.
unsafe fn take_pwstr(raw: PWSTR) -> String {
    let text = unsafe { raw.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    text
}

/// Enumerates all installed apps from `shell:AppsFolder`, filters out
/// non-application clutter, merges duplicate shortcuts pointing to the same
/// executable, and returns them sorted alphabetically.
#[must_use]
pub fn enumerate_apps() -> Vec<AppCatalogEntry> {
    let _com = ComGuard::init_sta();
    let mut raw = Vec::new();
    // SAFETY: COM STA is active on this thread and every returned COM pointer
    // is managed by `windows` RAII wrappers.
    unsafe {
        let Ok(folder): windows::core::Result<IShellItem> =
            SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
        else {
            return raw;
        };
        let Ok(items): windows::core::Result<IEnumShellItems> =
            folder.BindToHandler(None, &BHID_EnumItems)
        else {
            return raw;
        };
        // `System.Link.TargetParsingPath` ({B9B4B3FC-2B51-4A42-B5D8-324146AFCF25}, 2)
        let target_key = windows::Win32::Foundation::PROPERTYKEY {
            fmtid: windows::core::GUID::from_u128(0xB9B4_B3FC_2B51_4A42_B5D8_3241_46AF_CF25),
            pid: 2,
        };
        loop {
            let mut batch: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = batch[0].take() else {
                break;
            };
            let Ok(name_ptr) = item.GetDisplayName(SIGDN_NORMALDISPLAY) else {
                continue;
            };
            let name = take_pwstr(name_ptr);
            let Ok(id_ptr) = item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) else {
                continue;
            };
            let aumid = take_pwstr(id_ptr);
            if name.trim().is_empty() || aumid.trim().is_empty() {
                continue;
            }
            if !is_application(&name, &aumid) {
                continue;
            }
            let exe_path = resolve_exe_path(&item, &aumid, &target_key);
            raw.push(AppCatalogEntry {
                target: format!("shell:AppsFolder\\{aumid}"),
                name,
                aumid,
                exe_path,
            });
        }
    }
    dedupe_and_sort(raw)
}

unsafe fn resolve_exe_path(
    item: &IShellItem,
    aumid: &str,
    target_key: &windows::Win32::Foundation::PROPERTYKEY,
) -> Option<String> {
    if !aumid.contains('!')
        && aumid.to_ascii_lowercase().ends_with(".exe")
        && Path::new(aumid).is_absolute()
    {
        return Some(aumid.to_owned());
    }
    if let Ok(item2) = item.cast::<IShellItem2>()
        && let Ok(ptr) = unsafe { item2.GetString(target_key) }
    {
        let resolved = unsafe { take_pwstr(ptr) };
        if !resolved.is_empty() && resolved.to_ascii_lowercase().ends_with(".exe") {
            return Some(resolved);
        }
    }
    None
}

fn is_application(name: &str, aumid: &str) -> bool {
    let id = aumid.to_ascii_lowercase();
    if id.starts_with("http://") || id.starts_with("https://") {
        return false;
    }
    if !id.contains('!') {
        let skip_ext = [
            ".url", ".chm", ".txt", ".htm", ".html", ".pdf", ".rtf", ".msc",
        ];
        if skip_ext.iter().any(|ext| id.ends_with(ext)) {
            return false;
        }
    }
    let lower = name.to_ascii_lowercase();
    let clutter = [
        "uninstall ",
        "readme",
        "release notes",
        "documentation",
        "license",
        "manual",
    ];
    !clutter.iter().any(|word| lower.contains(word))
}

fn is_shared_host(exe_name: &str) -> bool {
    matches!(
        exe_name,
        "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "wt.exe"
            | "conhost.exe"
            | "rundll32.exe"
            | "explorer.exe"
            | "msedge.exe"
            | "chrome.exe"
            | "firefox.exe"
            | "javaw.exe"
            | "java.exe"
            | "python.exe"
            | "pythonw.exe"
            | "mmc.exe"
            | "control.exe"
            | "msiexec.exe"
            | "wsl.exe"
    )
}

fn main_score(entry: &AppCatalogEntry) -> (u8, usize) {
    let lower = entry.name.to_ascii_lowercase();
    let mut penalty = 0u8;
    if lower.contains("(x86)") || lower.contains("32-bit") {
        penalty += 2;
    }
    if lower.contains("safe mode")
        || lower.contains("skinned")
        || lower.contains("reset ")
        || lower.contains("configure ")
    {
        penalty += 3;
    }
    (penalty, entry.name.len())
}

fn dedupe_and_sort(entries: Vec<AppCatalogEntry>) -> Vec<AppCatalogEntry> {
    let mut by_name: HashMap<String, AppCatalogEntry> = HashMap::with_capacity(entries.len());
    for entry in entries {
        by_name.entry(entry.name.to_lowercase()).or_insert(entry);
    }

    let mut by_group: HashMap<String, AppCatalogEntry> = HashMap::with_capacity(by_name.len());
    for entry in by_name.into_values() {
        let key = entry
            .exe_path
            .as_deref()
            .and_then(|path| Path::new(path).file_name())
            .and_then(|file| file.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|exe| !is_shared_host(exe))
            .map_or_else(
                || format!("id:{}", entry.aumid.to_ascii_lowercase()),
                |exe| format!("exe:{exe}"),
            );
        match by_group.get(&key) {
            Some(existing) if main_score(existing) <= main_score(&entry) => {}
            _ => {
                by_group.insert(key, entry);
            }
        }
    }

    let mut result: Vec<AppCatalogEntry> = by_group.into_values().collect();
    result.sort_by_key(|a| a.name.to_lowercase());
    result
}

/* ----------------------------------------------------- Windows 11 start2.bin */

const START2_MAGIC_GUID: [u8; 16] = [
    0xE2, 0x7A, 0xE1, 0x4B, 0x01, 0xFC, 0x4D, 0x1B, 0x9C, 0x00, 0x81, 0x0B, 0xDE, 0x6E, 0x51, 0x85,
];
const START2_PROV_KEY_DW0: u32 = 0x3B21_D91E;
const START2_PAD_SEED_CONST: u32 = 0x00AF_4D97;
const START2_MIN_KEY_LEN: u32 = 0x40;
const START2_MAX_KEY_LEN: u32 = 0x80;
const START2_IV_LEN: usize = 0x10;
const START2_PAD_TOTAL: usize = 0x200;

struct Mt19937 {
    state: [u32; 624],
    index: usize,
}

impl Mt19937 {
    fn new(seed: u32) -> Self {
        let mut state = [0u32; 624];
        state[0] = seed;
        for i in 1..624 {
            let prev = state[i - 1];
            let x = prev ^ (prev >> 30);
            state[i] = x.wrapping_mul(0x6C07_8965).wrapping_add(i as u32);
        }
        Self { state, index: 624 }
    }

    fn refresh(&mut self) {
        for i in 0..624 {
            let y = (self.state[i] & 0x8000_0000) | (self.state[(i + 1) % 624] & 0x7FFF_FFFF);
            let mut val = self.state[(i + 397) % 624] ^ (y >> 1);
            if y & 1 != 0 {
                val ^= 0x9908_B0DF;
            }
            self.state[i] = val;
        }
        self.index = 0;
    }

    fn next_u32(&mut self) -> u32 {
        if self.index >= 624 {
            self.refresh();
        }
        let mut y = self.state[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^= y >> 18;
        y
    }

    fn discard(&mut self, n: usize) {
        for _ in 0..n {
            let _ = self.next_u32();
        }
    }
}

fn uniform_u32(mt: &mut Mt19937, range: u32) -> u32 {
    if range == 0 {
        return 0;
    }
    if range == u32::MAX {
        return mt.next_u32();
    }
    let bound = u64::from(range) + 1;
    let max_u32 = u64::from(u32::MAX);
    loop {
        let v = u64::from(mt.next_u32());
        let rem = v % bound;
        let cond_a = (max_u32 / bound) <= (v / bound);
        let cond_b = (max_u32 % bound) != u64::from(range);
        if !(cond_a && cond_b) {
            return rem as u32;
        }
    }
}

fn alpha_numeric_key(seed: u32, len: usize) -> Vec<u8> {
    let mut mt = Mt19937::new(seed);
    let v = loop {
        let v = u64::from(mt.next_u32());
        if (v / 0x3E9) <= 0x41_7873 {
            break v;
        }
    };
    mt.discard((v % 0x3E9) as usize);
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        let w = loop {
            let w = u64::from(mt.next_u32());
            if (w / 0x60) <= 0x2AA_AAA9 {
                break w;
            }
        };
        out.push(((w % 0x60) + 0x20) as u8);
    }
    out
}

fn derive_start2_key(sym_seed: u32) -> ([u8; 32], [u8; START2_IV_LEN]) {
    let mut mt = Mt19937::new(sym_seed);
    let key_seed = mt.next_u32();
    let rand_off = uniform_u32(&mut mt, START2_MAX_KEY_LEN - START2_MIN_KEY_LEN);
    let iv_seed = mt.next_u32();

    let key_len = (rand_off + START2_MIN_KEY_LEN) as usize;
    let key_bytes = alpha_numeric_key(key_seed, key_len);
    let iv_bytes = alpha_numeric_key(iv_seed, START2_IV_LEN);

    let mut key = [0u8; 32];
    key.copy_from_slice(&key_bytes[..32]);
    let mut iv = [0u8; START2_IV_LEN];
    iv.copy_from_slice(&iv_bytes[..START2_IV_LEN]);
    (key, iv)
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptOpenAlgorithmProvider(
        ph_algorithm: *mut *mut c_void,
        psz_alg_id: *const u16,
        psz_implementation: *const u16,
        dw_flags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(h_algorithm: *mut c_void, dw_flags: u32) -> i32;
    fn BCryptSetProperty(
        h_object: *mut c_void,
        psz_property: *const u16,
        pb_input: *const u8,
        cb_input: u32,
        dw_flags: u32,
    ) -> i32;
    fn BCryptGenerateSymmetricKey(
        h_algorithm: *mut c_void,
        ph_key: *mut *mut c_void,
        pb_key_object: *mut u8,
        cb_key_object: u32,
        pb_secret: *const u8,
        cb_secret: u32,
        dw_flags: u32,
    ) -> i32;
    fn BCryptDestroyKey(h_key: *mut c_void) -> i32;
    fn BCryptDecrypt(
        h_key: *mut c_void,
        pb_input: *const u8,
        cb_input: u32,
        p_padding_info: *const c_void,
        pb_iv: *mut u8,
        cb_iv: u32,
        pb_output: *mut u8,
        cb_output: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> i32;
}

fn aes_cbc_pkcs7_decrypt(ciphertext: &[u8], key: &[u8; 32], iv: &[u8; 16]) -> Option<Vec<u8>> {
    const BCRYPT_BLOCK_PADDING: u32 = 1;
    const ALG_AES: [u16; 4] = [b'A' as u16, b'E' as u16, b'S' as u16, 0];
    const PROP_CHAINING: [u16; 13] = [
        b'C' as u16,
        b'h' as u16,
        b'a' as u16,
        b'i' as u16,
        b'n' as u16,
        b'i' as u16,
        b'n' as u16,
        b'g' as u16,
        b'M' as u16,
        b'o' as u16,
        b'd' as u16,
        b'e' as u16,
        0,
    ];
    const MODE_CBC: [u16; 16] = [
        b'C' as u16,
        b'h' as u16,
        b'a' as u16,
        b'i' as u16,
        b'n' as u16,
        b'i' as u16,
        b'n' as u16,
        b'g' as u16,
        b'M' as u16,
        b'o' as u16,
        b'd' as u16,
        b'e' as u16,
        b'C' as u16,
        b'B' as u16,
        b'C' as u16,
        0,
    ];
    // SAFETY: Standard BCrypt AES-256-CBC-PKCS7 decryption with balanced cleanup.
    unsafe {
        let mut alg: *mut c_void = std::ptr::null_mut();
        if BCryptOpenAlgorithmProvider(&mut alg, ALG_AES.as_ptr(), std::ptr::null(), 0) < 0 {
            return None;
        }
        let prop_ok = BCryptSetProperty(
            alg,
            PROP_CHAINING.as_ptr(),
            MODE_CBC.as_ptr().cast::<u8>(),
            (MODE_CBC.len() * 2) as u32,
            0,
        ) >= 0;
        let mut hkey: *mut c_void = std::ptr::null_mut();
        let key_ok = prop_ok
            && BCryptGenerateSymmetricKey(
                alg,
                &mut hkey,
                std::ptr::null_mut(),
                0,
                key.as_ptr(),
                key.len() as u32,
                0,
            ) >= 0;

        let result = if key_ok {
            let mut iv_buf = *iv;
            let mut out_len = 0u32;
            let size_ok = BCryptDecrypt(
                hkey,
                ciphertext.as_ptr(),
                ciphertext.len() as u32,
                std::ptr::null(),
                iv_buf.as_mut_ptr(),
                iv_buf.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut out_len,
                BCRYPT_BLOCK_PADDING,
            ) >= 0;
            if size_ok && out_len > 0 {
                let mut plain = vec![0u8; out_len as usize];
                let mut iv_buf2 = *iv;
                let mut written = 0u32;
                if BCryptDecrypt(
                    hkey,
                    ciphertext.as_ptr(),
                    ciphertext.len() as u32,
                    std::ptr::null(),
                    iv_buf2.as_mut_ptr(),
                    iv_buf2.len() as u32,
                    plain.as_mut_ptr(),
                    plain.len() as u32,
                    &mut written,
                    BCRYPT_BLOCK_PADDING,
                ) >= 0
                {
                    plain.truncate(written as usize);
                    Some(plain)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if !hkey.is_null() {
            let _ = BCryptDestroyKey(hkey);
        }
        let _ = BCryptCloseAlgorithmProvider(alg, 0);
        result
    }
}

/// Decrypts a Windows 11 `start2.bin` blob and returns its UTF-8 JSON plaintext.
#[must_use]
pub fn decrypt_start2_bin(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 0x2C || bytes[..16] != START2_MAGIC_GUID {
        return None;
    }
    let ft_low = u32::from_le_bytes(bytes[0x20..0x24].try_into().ok()?);
    let ft_high = u32::from_le_bytes(bytes[0x24..0x28].try_into().ok()?);
    let tot_len = u32::from_le_bytes(bytes[0x28..0x2C].try_into().ok()?) as usize;
    if tot_len < START2_PAD_TOTAL {
        return None;
    }
    let cipher_len = tot_len - START2_PAD_TOTAL;
    let pad_seed = START2_PAD_SEED_CONST ^ ft_low;
    let mut pad_mt = Mt19937::new(pad_seed);
    let pre_pad = (pad_mt.next_u32() & 0x1FF) as usize;
    let post_pad = START2_PAD_TOTAL - pre_pad;
    let cipher_off = 0x2C + pre_pad;
    if bytes.len() < cipher_off.checked_add(cipher_len)?.checked_add(post_pad)? {
        return None;
    }
    let ciphertext = &bytes[cipher_off..cipher_off + cipher_len];
    let sym_seed = ft_high ^ ft_low ^ START2_PROV_KEY_DW0;
    let (key, iv) = derive_start2_key(sym_seed);
    let plain = aes_cbc_pkcs7_decrypt(ciphertext, &key, &iv)?;
    String::from_utf8(plain).ok()
}

/// Extracts ordered pinned app IDs (with leading `W~` / `P~` prefix stripped)
/// from decrypted `start2.bin` JSON.
#[must_use]
pub fn parse_start2_pinned_json(json: &str) -> Vec<String> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(list) = root.get("pinnedList").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        if let Some(raw_id) = item.get("id").and_then(serde_json::Value::as_str) {
            let cleaned = raw_id
                .strip_prefix("W~")
                .or_else(|| raw_id.strip_prefix("P~"))
                .unwrap_or(raw_id)
                .trim();
            if !cleaned.is_empty() {
                out.push(cleaned.to_owned());
            }
        }
    }
    out
}

/// Reads the current user's Windows 11 Start Menu pinned apps from `start2.bin`.
/// Returns an empty vector if unavailable or unreadable.
#[must_use]
pub fn windows_start_pinned() -> Vec<String> {
    let Ok(local_app_data) = std::env::var("LOCALAPPDATA") else {
        return Vec::new();
    };
    let path = Path::new(&local_app_data).join(
        r"Packages\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\LocalState\start2.bin",
    );
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Some(json) = decrypt_start2_bin(&bytes) else {
        return Vec::new();
    };
    parse_start2_pinned_json(&json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, aumid: &str, exe: Option<&str>) -> AppCatalogEntry {
        AppCatalogEntry {
            name: name.to_owned(),
            aumid: aumid.to_owned(),
            target: format!("shell:AppsFolder\\{aumid}"),
            exe_path: exe.map(str::to_owned),
        }
    }

    #[test]
    fn filters_documents_urls_and_uninstallers() {
        assert!(!is_application("VLC Website", "https://videolan.org"));
        assert!(!is_application("Help", "app\\help.chm"));
        assert!(!is_application("Uninstall Foo", "foo.exe"));
        assert!(is_application("Visual Studio Code", "Microsoft.VSCode"));
        assert!(is_application(
            "Calculator",
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
        ));
    }

    #[test]
    fn deduplicates_same_exe_keeping_main_shortcut_but_preserves_shared_hosts() {
        let items = vec![
            entry(
                "VLC media player skinned",
                "vlc_skin",
                Some(r"C:\VLC\vlc.exe"),
            ),
            entry("VLC media player", "vlc_main", Some(r"C:\VLC\vlc.exe")),
            entry("Alpha PWA", "pwa_a", Some(r"C:\Edge\msedge.exe")),
            entry("Beta PWA", "pwa_b", Some(r"C:\Edge\msedge.exe")),
        ];
        let deduped = dedupe_and_sort(items);
        let names: Vec<&str> = deduped.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha PWA", "Beta PWA", "VLC media player"]);
    }

    #[test]
    fn parses_start2_pinned_json_and_strips_prefixes() {
        let sample = r#"{"pinnedList":[{"id":"W~MSEdge","pinnedBy":1},{"id":"P~chat.zalo.me!App","pinnedBy":4},{"folder":true}]}"#;
        assert_eq!(
            parse_start2_pinned_json(sample),
            vec!["MSEdge", "chat.zalo.me!App"]
        );
    }

    #[test]
    fn reads_local_windows_11_start2_bin_when_present() {
        let pins = windows_start_pinned();
        eprintln!("windows_start_pinned ({}): {:?}", pins.len(), pins);
    }
}
