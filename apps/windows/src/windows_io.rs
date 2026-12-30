use luma_core::save_png;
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
pub struct SavedShot {
    pub path: PathBuf,
    pub tracked: bool,
    png: Vec<u8>,
    dib: Vec<u8>,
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
    pub fn save(&self, pixels: &[u8], w: u32, h: u32) -> io::Result<SavedShot> {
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
        let saved = save_png(&self.root, &self.receipts(), &stamp, &png)?;
        Ok(SavedShot {
            path: saved.path,
            tracked: saved.tracked,
            png,
            dib: crate::dib::from_rgb(pixels, w, h),
        })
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
    write_clipboard(hwnd, Content::Text(bytes), None)
}

pub unsafe fn current_shot(owner: HWND, sequence: u32) -> bool {
    sequence != 0 && sequence == GetClipboardSequenceNumber() && GetClipboardOwner() == owner
}

pub unsafe fn copy_shot(
    hwnd: HWND,
    shot: &SavedShot,
    as_path: bool,
    expected: Option<u32>,
) -> bool {
    if as_path {
        write_clipboard(hwnd, Content::Text(&wpath(&shot.path)), expected)
    } else {
        write_clipboard(hwnd, Content::Image(shot), expected)
    }
}

enum Content<'a> {
    Text(&'a [u16]),
    Image(&'a SavedShot),
}

// SetClipboardData takes ownership only on success.
struct Block(HGLOBAL);
impl Drop for Block {
    fn drop(&mut self) {
        unsafe {
            GlobalFree(self.0);
        }
    }
}
impl Block {
    unsafe fn new(bytes: &[u8]) -> Option<Self> {
        let mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len());
        if mem.is_null() {
            return None;
        }
        let block = Self(mem);
        let dst = GlobalLock(mem);
        if dst.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
        GlobalUnlock(mem);
        Some(block)
    }
    unsafe fn publish(self, format: u32) -> bool {
        if format == 0 || SetClipboardData(format, self.0).is_null() {
            return false;
        }
        std::mem::forget(self);
        true
    }
}

pub const CF_DIB: u32 = 8;
pub const CF_UNICODETEXT: u32 = 13;

unsafe fn clipboard_blocks(content: Content<'_>) -> Option<Vec<(u32, Block)>> {
    let mut blocks = Vec::with_capacity(2);
    match content {
        Content::Image(shot) => {
            let png = RegisterClipboardFormatW(wide("PNG").as_ptr());
            if png != 0 {
                if let Some(data) = Block::new(&shot.png) {
                    blocks.push((png, data));
                }
            }
            if let Some(data) = Block::new(&shot.dib) {
                blocks.push((CF_DIB, data));
            }
        }
        Content::Text(text) => {
            let bytes =
                std::slice::from_raw_parts(text.as_ptr().cast(), std::mem::size_of_val(text));
            blocks.push((CF_UNICODETEXT, Block::new(bytes)?));
        }
    }
    (!blocks.is_empty()).then_some(blocks)
}

unsafe fn write_clipboard(hwnd: HWND, content: Content<'_>, expected: Option<u32>) -> bool {
    let Some(blocks) = clipboard_blocks(content) else {
        return false;
    };
    for _ in 0..6 {
        if OpenClipboard(hwnd) != 0 {
            let mut copied = false;
            // A copy in another app may have won the race while we prepared the image.
            if expected.is_none_or(|seq| current_shot(hwnd, seq)) && EmptyClipboard() != 0 {
                for (format, block) in blocks {
                    copied |= block.publish(format);
                }
            }
            CloseClipboard();
            return copied;
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    false
}

#[test]
fn screenshot_formats_and_quick_drop() {
    use crate::quick_drop::clipboard_payload;
    use luma_core::transfer::Payload;

    let dir = std::env::temp_dir().join(format!("LumaClipboard-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let lib = Library {
        root: dir.join("临时 测试"),
        private: dir.join("private"),
    };
    let shot = lib.save(&[255, 0, 0, 0, 0, 255], 1, 2).unwrap();
    let original = fs::read(&shot.path).unwrap();
    fs::remove_dir_all(dir).unwrap();

    // Read the same movable blocks Win32 would receive, without opening the user's clipboard.
    unsafe {
        let path = wpath(&shot.path);
        let png = RegisterClipboardFormatW(wide("PNG").as_ptr());
        let get = |blocks: &[(u32, Block)], format| {
            blocks
                .iter()
                .find(|(id, _)| *id == format)
                .map_or(null_mut(), |(_, block)| block.0)
        };
        let image = clipboard_blocks(Content::Image(&shot)).unwrap();
        let picture = clipboard_payload(None, |format| get(&image, format));
        assert!(matches!(picture, Some(Payload::Image(data)) if data.starts_with(&original)));
        assert_eq!(image.iter().map(|b| b.0).collect::<Vec<_>>(), [png, CF_DIB]);
        assert!(get(&image, CF_UNICODETEXT).is_null());
        let text = clipboard_blocks(Content::Text(&path)).unwrap();
        let file = clipboard_payload(Some(&shot.path), |format| get(&text, format));
        assert!(
            matches!(file, Some(Payload::Paths(paths)) if paths.as_slice() == std::slice::from_ref(&shot.path))
        );
        assert_eq!(text.len(), 1);
        assert_eq!(text[0].0, CF_UNICODETEXT);
        let only_path = clipboard_payload(None, |format| get(&text, format));
        assert!(matches!(only_path, Some(Payload::Text(t)) if Path::new(&t) == shot.path));
    }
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
