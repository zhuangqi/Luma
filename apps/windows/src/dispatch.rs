use std::cell::RefCell;

// Menus and modal dialogs can pump nested window messages while the outer
// handler still owns the app. The save result lives in the channel, so always
// check it when that handler returns, even if a nested wake-up was skipped.
pub fn dispatch<T, R>(
    slot: &RefCell<Option<T>>,
    handle: impl FnOnce(&mut T) -> Option<R>,
    check_save: impl FnOnce(&mut T),
) -> Option<R> {
    let mut guard = slot.try_borrow_mut().ok()?;
    let app = guard.as_mut()?;
    let result = handle(app);
    check_save(app);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn save_wakeup_during_modal_dispatch_is_delivered_once() {
        let (tx, rx) = mpsc::channel();
        let slot = RefCell::new(Some(Vec::new()));
        let check_save = |saved: &mut Vec<u32>| saved.extend(rx.try_iter());
        let result = dispatch(
            &slot,
            |_| {
                tx.send(42).unwrap();
                let nested = dispatch(&slot, |_| Some(1), check_save);
                assert_eq!(nested, None);
                Some(7)
            },
            check_save,
        );
        assert_eq!(result, Some(7));
        assert_eq!(slot.borrow().as_deref(), Some([42].as_slice()));
        dispatch(&slot, |_| None::<()>, check_save);
        assert_eq!(slot.borrow().as_deref(), Some([42].as_slice()));
    }

    #[test]
    fn idle_wakeup_checks_the_channel_even_without_a_window_handler() {
        let slot = RefCell::new(Some(false));
        let result = dispatch(&slot, |_| None::<()>, |received| *received = true);
        assert_eq!(result, None);
        assert_eq!(*slot.borrow(), Some(true));
    }
}
