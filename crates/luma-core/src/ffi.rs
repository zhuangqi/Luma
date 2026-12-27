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
