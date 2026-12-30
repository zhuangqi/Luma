#pragma once
#include <stdint.h>
#include <stddef.h>
typedef struct LumaSession LumaSession;
typedef struct { double x,y; } LumaPoint;
typedef struct { double x,y,w,h; } LumaRect;
typedef struct {
    LumaRect area;
    size_t count;
    double width;
    uint32_t rgb;
    uint8_t mode,redo,idle;
} LumaState;
typedef struct {
    const LumaPoint *points;
    size_t count;
    double width;
    uint32_t rgb;
    uint8_t mode;
} LumaStroke;
typedef struct { uint64_t next_secs; uint32_t moved,failures; } LumaSweep;
typedef struct { char *value; int32_t status; } LumaSaved;
LumaSession *luma_new(double w, double h, double scale);
void luma_free(LumaSession *s);
// Copied synchronously, front to back, in local image pixels. NULL is valid for count=0.
void luma_set_window_rects(LumaSession *s, const LumaRect *rects, size_t count);
// Returns an empty rect when there is no preview. Does not change the selection.
LumaRect luma_window_preview(const LumaSession *s, LumaPoint p);
LumaState luma_state(const LumaSession *s);
uint8_t luma_hit(const LumaSession *s, LumaPoint p);
void luma_down(LumaSession *s, LumaPoint p);
void luma_drag(LumaSession *s, LumaPoint p);
void luma_up(LumaSession *s, LumaPoint p);
// 0 = select, 1 = pen, 2 = unfilled rectangle (default after selecting).
void luma_tool(LumaSession *s, uint8_t mode, uint32_t rgb, double width);
void luma_undo(LumaSession *s);
void luma_redo(LumaSession *s);
void luma_clear(LumaSession *s);
void luma_all(LumaSession *s);
// While moving the selection, add this pixel offset to all preview strokes.
// Mouse-up commits the translation to the points and resets the offset to zero.
LumaPoint luma_preview_offset(const LumaSession *s);
// Points are borrowed until the next mutation. Sessions are confined to the UI thread.
LumaStroke luma_stroke(const LumaSession *s, size_t index);
// 0 = saved, 1 = saved without receipt, -1 = I/O error (value holds details).
LumaSaved luma_save(const char *root,const char *receipts,const char *stamp,const uint8_t *png,size_t len);
void luma_string_free(char *value);
LumaSweep luma_sweep(const char *root,const char *receipts,uint64_t seconds,uint8_t (*recycle)(const char*));
// Synchronous. The context is borrowed only while this call is running.
LumaSweep luma_sweep_cancellable(const char *root, const char *receipts, uint64_t seconds,
                                 const void *context, uint8_t (*cancelled)(const void *),
                                 uint8_t (*recycle)(const char *));

// Quick Drop. The wake and bitmap conversion functions run on worker threads
// and must remain valid for the process lifetime. Wake only enqueues UI work.
typedef struct LumaDrop LumaDrop;
LumaDrop *luma_drop_new(const char *dir,const char *downloads,void (*wake)(void));
void luma_drop_free(LumaDrop *);
char *luma_drop_view(const LumaDrop *);
// Poll on the UI thread. The synchronous callback returns 1 on clipboard success.
// Consume once per refresh with either the JSON view or the plain notice.
char *luma_drop_poll_view(const LumaDrop *, uint8_t (*copy_text)(const char *));
char *luma_drop_poll(const LumaDrop *, uint8_t (*copy_text)(const char *));
char *luma_drop_text(const LumaDrop *);
// Use cancel_at with the displayed cancelToken to ignore stale clicks.
// Returns NULL on success. All returned strings use luma_string_free.
char *luma_drop_action(const LumaDrop *,const char *action,const char *value,size_t token);
char *luma_drop_image(const LumaDrop *,const uint8_t *data,size_t count);
// The encoder borrows its input and context only for this call. Invoke the
// sink synchronously with one PNG on success, or return without calling it.
typedef void (*LumaPngSink)(void *context,const uint8_t *png,size_t count);
typedef void (*LumaBitmapEncoder)(const uint8_t *data,size_t count,void *context,LumaPngSink);
char *luma_drop_bitmap(const LumaDrop *,const uint8_t *data,size_t count,LumaBitmapEncoder);
