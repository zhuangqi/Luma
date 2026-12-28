use luma_core::{save_png, Saved};
use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::*,
        System::{Com::CoTaskMemFree, DataExchange::*, Memory::*, SystemInformation::GetLocalTime},
        UI::Shell::*,
    },
};
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn wpath(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}
pub unsafe fn known(id: &GUID) -> Option<PathBuf> {
    let mut data = null_mut();
    if SHGetKnownFolderPath(id, 0, null_mut(), &mut data) < 0 || data.is_null() {
        return None;
    }
    let mut n = 0;
    while *data.add(n) != 0 {
        n += 1;
    }
    let s = OsString::from_wide(std::slice::from_raw_parts(data, n));
    CoTaskMemFree(data.cast());
    Some(PathBuf::from(s))
}
#[derive(Clone)]
pub struct Library {
    pub root: PathBuf,
    pub private: PathBuf,
}
impl Library {
    pub unsafe fn new() -> Option<Self> {
        Some(Self {
            root: known(&FOLDERID_Pictures)?.join("Luma"),
            private: known(&FOLDERID_LocalAppData)?.join("Luma"),
        })
    }
    pub fn receipts(&self) -> PathBuf {
        self.private.join("Receipts")
    }
    pub fn save(&self, pixels: &[u8], w: u32, h: u32) -> io::Result<Saved> {
        let mut time = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut time) };
        let stamp = format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
        );
        let mut png = vec![];
        {
            let mut encoder = png::Encoder::new(&mut png, w, h);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header().map_err(io::Error::other)?;
            writer.write_image_data(pixels).map_err(io::Error::other)?;
            writer.finish().map_err(io::Error::other)?;
        }
        save_png(&self.root, &self.receipts(), &stamp, &png)
    }
    pub unsafe fn open(&self, owner: HWND) -> bool {
        fs::create_dir_all(&self.root).is_ok()
            && (ShellExecuteW(
                owner,
                wide("open").as_ptr(),
                wpath(&self.root).as_ptr(),
                null(),
                null(),
                1,
            ) as usize)
                > 32
    }
}
pub unsafe fn copy_path(hwnd: HWND, p: &Path) -> bool {
    copy_wide(hwnd, &wpath(p))
}
pub unsafe fn copy_wide(hwnd: HWND, bytes: &[u16]) -> bool {
    const UNICODE_TEXT: u32 = 13;
    let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len() * 2);
    if mem.is_null() {
        return false;
    }
    let dst = GlobalLock(mem);
    if dst.is_null() {
        GlobalFree(mem);
        return false;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
    GlobalUnlock(mem);
    for _ in 0..6 {
        if OpenClipboard(hwnd) != 0 {
            let ok = EmptyClipboard() != 0 && !SetClipboardData(UNICODE_TEXT, mem).is_null();
            CloseClipboard();
            if !ok {
                GlobalFree(mem);
            }
            return ok;
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    GlobalFree(mem);
    false
}
pub unsafe fn recycle(path: &Path) -> bool {
    // No direct DeleteFile fallback. Reject remote drives; tell the shell to warn
    // if an operation cannot be undone instead of consenting to permanent deletion.
    let Some(root) = path.ancestors().last() else {
        return false;
    };
    let drive = wpath(root);
    if drive.len() != 4 || drive[1] != b':' as u16 {
        return false;
    }
    if windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) != 3 {
        return false;
    }
    let mut query = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    if SHQueryRecycleBinW(drive.as_ptr(), &mut query) < 0 {
        return false;
    }
    let mut source = wpath(path);
    source.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: source.as_ptr(),
        fFlags: (FOF_ALLOWUNDO
            | FOF_WANTNUKEWARNING
            | FOF_NO_UI
            | FOF_NO_CONNECTED_ELEMENTS
            | FOF_NORECURSION) as u16,
        ..Default::default()
    };
    SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0 && !path.exists()
}
