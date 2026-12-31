//! Small C ABI consumed by the macOS target. All calls are synchronous. The host
//! provides valid UTF-8 C strings and owns all input buffers for the call duration.
use crate::*;
use std::{
    ffi::{c_char, c_void, CStr, CString},
    path::Path,
};
#[repr(C)]
pub struct State {
    area: Rect,
    count: usize,
    width: f64,
    rgb: u32,
    mode: u8,
    redo: u8,
    idle: u8,
}
#[repr(C)]
pub struct StrokeView {
    points: *const Point,
    count: usize,
    width: f64,
    rgb: u32,
    mode: u8,
}
#[repr(C)]
pub struct SaveResult {
    value: *mut c_char,
    status: i32,
}

#[no_mangle]
pub extern "C" fn luma_new(w: f64, h: f64, scale: f64) -> *mut Session {
    Box::into_raw(Box::new(Session::new(w, h, scale)))
}
#[no_mangle]
pub unsafe extern "C" fn luma_free(s: *mut Session) {
    if !s.is_null() {
        drop(Box::from_raw(s));
    }
}
#[no_mangle]
pub unsafe extern "C" fn luma_set_window_rects(s: &mut Session, rects: *const Rect, count: usize) {
    let windows = if count == 0 || rects.is_null() {
        Vec::new()
    } else {
        std::slice::from_raw_parts(rects, count).to_vec()
    };
    s.set_window_rects(windows);
}
#[no_mangle]
pub extern "C" fn luma_window_preview(s: &Session, p: Point) -> Rect {
    s.window_preview(p).unwrap_or_default()
}
#[no_mangle]
pub extern "C" fn luma_state(s: &Session) -> State {
    State {
        area: s.area,
        count: s.strokes.len(),
        width: s.width,
        rgb: s.rgb,
        mode: s.mode as u8,
        redo: s.can_redo() as u8,
        idle: s.idle() as u8,
    }
}
#[no_mangle]
pub extern "C" fn luma_hit(s: &Session, p: Point) -> u8 {
    s.hit(p)
}
#[no_mangle]
pub extern "C" fn luma_down(s: &mut Session, p: Point) {
    s.down(p);
}
#[no_mangle]
pub extern "C" fn luma_drag(s: &mut Session, p: Point) {
    s.drag(p);
}
#[no_mangle]
pub extern "C" fn luma_up(s: &mut Session, p: Point) {
    s.up(p);
}
#[no_mangle]
pub extern "C" fn luma_tool(s: &mut Session, mode: u8, rgb: u32, width: f64) {
    if s.idle() {
        s.mode = match mode {
            1 if s.area.valid() => Mode::Pen,
            2 if s.area.valid() => Mode::Rectangle,
            _ => Mode::Select,
        };
        s.rgb = rgb;
        s.width = width.clamp(1., 40.);
    }
}
#[no_mangle]
pub extern "C" fn luma_undo(s: &mut Session) {
    s.undo();
}
#[no_mangle]
pub extern "C" fn luma_redo(s: &mut Session) {
    s.redo();
}
#[no_mangle]
pub extern "C" fn luma_clear(s: &mut Session) {
    s.clear();
}
#[no_mangle]
pub extern "C" fn luma_all(s: &mut Session) {
    s.all();
}
#[no_mangle]
pub extern "C" fn luma_preview_offset(s: &Session) -> Point {
    s.preview_offset()
}
#[no_mangle]
pub extern "C" fn luma_stroke(s: &Session, index: usize) -> StrokeView {
    match s.strokes.get(index) {
        Some(t) => StrokeView {
            points: t.points.as_ptr(),
            count: t.points.len(),
            width: t.width,
            rgb: t.rgb,
            mode: t.mode as u8,
        },
        None => StrokeView {
            points: std::ptr::null(),
            count: 0,
            width: 0.,
            rgb: 0,
            mode: 0,
        },
    }
}
#[no_mangle]
pub unsafe extern "C" fn luma_save(
    root: *const c_char,
    records: *const c_char,
    stamp: *const c_char,
    png: *const u8,
    len: usize,
) -> SaveResult {
    let root = CStr::from_ptr(root).to_string_lossy();
    let records = CStr::from_ptr(records).to_string_lossy();
    let stamp = CStr::from_ptr(stamp).to_string_lossy();
    let data = std::slice::from_raw_parts(png, len);
    let (value, status) = match save_png(
        Path::new(root.as_ref()),
        Path::new(records.as_ref()),
        &stamp,
        data,
    ) {
        Ok(saved) => (
            saved.path.to_string_lossy().into_owned(),
            if saved.tracked { 0 } else { 1 },
        ),
        Err(e) => (e.to_string(), -1),
    };
    SaveResult {
        value: CString::new(value).unwrap_or_default().into_raw(),
        status,
    }
}
#[no_mangle]
pub unsafe extern "C" fn luma_string_free(value: *mut c_char) {
    if !value.is_null() {
        drop(CString::from_raw(value));
    }
}
#[no_mangle]
pub unsafe extern "C" fn luma_sweep(
    root: *const c_char,
    records: *const c_char,
    seconds: u64,
    recycle: extern "C" fn(*const c_char) -> u8,
) -> Sweep {
    luma_sweep_cancellable(root, records, seconds, std::ptr::null(), None, recycle)
}
#[no_mangle]
pub unsafe extern "C" fn luma_sweep_cancellable(
    root: *const c_char,
    records: *const c_char,
    seconds: u64,
    context: *const c_void,
    cancelled: Option<extern "C" fn(*const c_void) -> u8>,
    recycle: extern "C" fn(*const c_char) -> u8,
) -> Sweep {
    let root = CStr::from_ptr(root).to_string_lossy();
    let records = CStr::from_ptr(records).to_string_lossy();
    store::sweep_unless_cancelled(
        Path::new(root.as_ref()),
        Path::new(records.as_ref()),
        seconds,
        || cancelled.is_some_and(|check| check(context) != 0),
        |p| CString::new(p.to_string_lossy().as_bytes()).is_ok_and(|s| recycle(s.as_ptr()) != 0),
    )
}

use transfer::{Hub, Payload};
fn returned(s: String) -> *mut c_char {
    CString::new(s).map_or(std::ptr::null_mut(), CString::into_raw)
}

#[no_mangle]
pub unsafe extern "C" fn luma_ocr_key_source(private_dir: *const c_char) -> i32 {
    let dir = CStr::from_ptr(private_dir).to_string_lossy();
    ocr::key_source(Path::new(dir.as_ref())).map_or(-1, |source| source as i32)
}

#[no_mangle]
pub unsafe extern "C" fn luma_ocr_set_key(key: *const c_char) -> *mut c_char {
    let key = (!key.is_null()).then(|| CStr::from_ptr(key).to_string_lossy());
    match ocr::set_key(key.as_deref()) {
        Ok(()) => std::ptr::null_mut(),
        Err(error) => returned(error.to_owned()),
    }
}

#[no_mangle]
pub extern "C" fn luma_language(index: usize) -> *mut c_char {
    ocr::LANGUAGES
        .get(index)
        .map_or(std::ptr::null_mut(), |s| returned((*s).to_owned()))
}

#[no_mangle]
pub unsafe extern "C" fn luma_translation_target(text: *const c_char) -> usize {
    if text.is_null() {
        return 0;
    }
    ocr::translation_target(&CStr::from_ptr(text).to_string_lossy())
}

#[no_mangle]
pub unsafe extern "C" fn luma_translate(
    text: *const c_char,
    target: usize,
    private_dir: *const c_char,
    success: &mut u8,
) -> *mut c_char {
    *success = 0;
    if text.is_null() || private_dir.is_null() {
        return std::ptr::null_mut();
    }
    let dir = CStr::from_ptr(private_dir).to_string_lossy();
    let text = CStr::from_ptr(text).to_string_lossy();
    match ocr::translate(&text, target, Path::new(dir.as_ref())) {
        Ok(text) => {
            *success = 1;
            returned(text)
        }
        Err(error) => returned(error),
    }
}

#[no_mangle]
pub unsafe extern "C" fn luma_translate_layout(
    layout: *const c_char,
    private_dir: *const c_char,
    success: &mut u8,
) -> *mut c_char {
    *success = 0;
    if layout.is_null() || private_dir.is_null() {
        return std::ptr::null_mut();
    }
    let dir = CStr::from_ptr(private_dir).to_string_lossy();
    let Ok(blocks) = serde_json::from_slice(CStr::from_ptr(layout).to_bytes()) else {
        return returned("识别结果异常。".into());
    };
    layout_result(
        ocr::inline::translate(blocks, Path::new(dir.as_ref())),
        success,
    )
}

fn layout_result(result: Result<Vec<ocr::inline::Block>, String>, success: &mut u8) -> *mut c_char {
    match result {
        Ok(blocks) => match serde_json::to_string(&blocks) {
            Ok(json) => {
                *success = 1;
                returned(json)
            }
            Err(_) => returned("无法读取文字位置。".into()),
        },
        Err(error) => returned(error),
    }
}

#[no_mangle]
pub unsafe extern "C" fn luma_ocr(
    rgba: *const u8,
    len: usize,
    w: u32,
    h: u32,
    layout: u8,
    private_dir: *const c_char,
    success: &mut u8,
) -> *mut c_char {
    *success = 0;
    if rgba.is_null()
        || private_dir.is_null()
        || len > isize::MAX as usize
        || (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            != Some(len)
    {
        return returned("选区像素无效。".into());
    }
    let mut rgb = Vec::with_capacity(len / 4 * 3);
    for p in std::slice::from_raw_parts(rgba, len).chunks_exact(4) {
        rgb.extend_from_slice(&p[..3]);
    }
    let dir = CStr::from_ptr(private_dir).to_string_lossy();
    if layout != 0 {
        return layout_result(
            ocr::inline::locate(rgb, w, h, Path::new(dir.as_ref())),
            success,
        );
    }
    match ocr::recognize(rgb, w, h, Path::new(dir.as_ref())) {
        Ok(text) => {
            *success = 1;
            returned(text)
        }
        Err(error) => returned(error),
    }
}
#[no_mangle]
// An extern "C" fn pointer does not implement Rust's Fn() on our minimum toolchain.
#[allow(clippy::redundant_closure)]
pub unsafe extern "C" fn luma_drop_new(
    dir: *const c_char,
    inbox: *const c_char,
    wake: extern "C" fn(),
) -> *mut Hub {
    let path = |s| std::path::PathBuf::from(CStr::from_ptr(s).to_string_lossy().as_ref());
    Box::into_raw(Box::new(Hub::start(path(dir), path(inbox), move || wake())))
}
#[no_mangle]
pub unsafe extern "C" fn luma_drop_free(h: *mut Hub) {
    if !h.is_null() {
        drop(Box::from_raw(h))
    }
}
#[no_mangle]
pub extern "C" fn luma_drop_view(h: &Hub) -> *mut c_char {
    returned(serde_json::to_string(&h.view()).unwrap_or_default())
}
fn clipboard(copy: extern "C" fn(*const c_char) -> u8) -> impl FnOnce(&str) -> bool {
    move |text| CString::new(text).is_ok_and(|s| copy(s.as_ptr()) != 0)
}
#[no_mangle]
pub extern "C" fn luma_drop_poll_view(
    h: &Hub,
    copy_text: extern "C" fn(*const c_char) -> u8,
) -> *mut c_char {
    returned(serde_json::to_string(&h.poll(clipboard(copy_text))).unwrap_or_default())
}
#[no_mangle]
pub extern "C" fn luma_drop_poll(
    h: &Hub,
    copy_text: extern "C" fn(*const c_char) -> u8,
) -> *mut c_char {
    returned(h.poll_notice(clipboard(copy_text)))
}
#[no_mangle]
pub extern "C" fn luma_drop_text(h: &Hub) -> *mut c_char {
    returned(h.text().unwrap_or_default())
}
fn outcome(r: std::io::Result<()>) -> *mut c_char {
    r.err()
        .map_or(std::ptr::null_mut(), |e| returned(e.to_string()))
}
#[no_mangle]
pub unsafe extern "C" fn luma_drop_action(
    h: &Hub,
    cmd: *const c_char,
    value: *const c_char,
    token: usize,
) -> *mut c_char {
    let Ok(v) = CStr::from_ptr(value).to_str() else {
        return returned("无效文本".into());
    };
    outcome(match CStr::from_ptr(cmd).to_bytes() {
        b"pair" => h.pair(v),
        b"select" | b"forget" => h.select(v, CStr::from_ptr(cmd).to_bytes() == b"forget"),
        b"confirm" => {
            h.confirm(token, v == "yes");
            Ok(())
        }
        b"panel" => {
            h.panel(v == "open");
            Ok(())
        }
        b"disable" => {
            h.disable();
            Ok(())
        }
        b"cancel" => {
            h.cancel();
            Ok(())
        }
        b"cancel_at" => {
            h.cancel_at(token);
            Ok(())
        }
        b"copied" => {
            h.copied();
            Ok(())
        }
        b"text" => h.send(Payload::Text(v.to_owned())),
        b"paths" => serde_json::from_str(v)
            .map_err(std::io::Error::from)
            .and_then(|p| h.send(Payload::Paths(p))),
        _ => Err(std::io::Error::other("未知操作")),
    })
}
#[no_mangle]
pub unsafe extern "C" fn luma_drop_image(h: &Hub, p: *const u8, len: usize) -> *mut c_char {
    luma_drop_bitmap(h, p, len, None)
}

type PngSink = unsafe extern "C" fn(*mut c_void, *const u8, usize);
type BitmapEncoder = extern "C" fn(*const u8, usize, *mut c_void, PngSink);

fn encode_bitmap(bytes: &[u8], encode: BitmapEncoder) -> std::io::Result<Vec<u8>> {
    unsafe extern "C" fn save(context: *mut c_void, p: *const u8, len: usize) {
        if !p.is_null() && (1..=transfer::MAX_IMAGE).contains(&len) {
            // The synchronous encoder returns our original context and
            // lends a contiguous buffer for this callback only.
            *context.cast::<Vec<u8>>() = std::slice::from_raw_parts(p, len).to_vec();
        }
    }
    let mut png = Vec::<u8>::new();
    encode(bytes.as_ptr(), bytes.len(), (&raw mut png).cast(), save);
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(std::io::Error::other("图片转换失败或超过大小限制"));
    }
    Ok(png)
}

#[no_mangle]
pub unsafe extern "C" fn luma_drop_bitmap(
    h: &Hub,
    p: *const u8,
    len: usize,
    encode: Option<BitmapEncoder>,
) -> *mut c_char {
    if p.is_null() || !(1..=transfer::MAX_IMAGE).contains(&len) {
        return returned("图片为空或过大".into());
    }
    let bytes = std::slice::from_raw_parts(p, len).to_vec();
    outcome(h.send(match encode {
        Some(encode) => Payload::bitmap(bytes, move |data| encode_bitmap(data, encode)),
        None => Payload::Image(bytes),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_rejects_bad_stride_and_ignores_alpha_on_solid_crops() {
        let pixels = [12, 24, 36, 0, 12, 24, 36, 255];
        for len in [7, 8] {
            let mut ok = 1;
            unsafe {
                let result = luma_ocr(pixels.as_ptr(), len, 2, 1, 0, c".".as_ptr(), &mut ok);
                assert_eq!(ok, 0);
                let error = CStr::from_ptr(result).to_str().unwrap();
                assert!(error.starts_with(if len == 7 {
                    "选区像素无效"
                } else {
                    "未识别到文字"
                }));
                luma_string_free(result);
            }
        }
    }

    #[test]
    fn window_list_is_copied_and_empty_input_is_allowed() {
        let mut s = Session::new(400., 300., 2.);
        let p = Point::new(32., 40.);
        let rect = Rect::from_corners(p, Point::new(200., 240.));
        {
            let windows = [rect];
            unsafe { luma_set_window_rects(&mut s, windows.as_ptr(), windows.len()) };
        }
        assert_eq!(luma_window_preview(&s, p), rect);
        assert!(!luma_state(&s).area.valid());
        luma_down(&mut s, p);
        luma_up(&mut s, p);
        assert_eq!(luma_state(&s).area, rect);
        luma_clear(&mut s);
        unsafe { luma_set_window_rects(&mut s, std::ptr::null(), 0) };
        assert!(!luma_window_preview(&s, p).valid());
    }

    #[test]
    fn bitmap_encoder_borrows_input_and_returns_owned_png() {
        extern "C" fn convert(p: *const u8, len: usize, context: *mut c_void, sink: PngSink) {
            let input = unsafe { std::slice::from_raw_parts(p, len) };
            let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
            out.extend_from_slice(input);
            unsafe { sink(context, out.as_ptr(), out.len()) };
        }
        extern "C" fn skip(_: *const u8, _: usize, _: *mut c_void, _: PngSink) {}
        assert_eq!(
            encode_bitmap(b"bitmap", convert).unwrap(),
            b"\x89PNG\r\n\x1a\nbitmap"
        );
        assert!(encode_bitmap(b"invalid", skip).is_err());
    }
}
