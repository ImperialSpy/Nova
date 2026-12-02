//! Named GPU events around the copies we record (`VICTORY_COPY_MARKS=1`, off by default).
//!
//! A GPU trace (Nsight Graphics, PIX) lists every copy a frame makes but not who asked for
//! it: the title's own copies and the ones we make to keep memory in step look alike there.
//! With the switch on, each copy we record sits in an event named after its source, so a
//! trace's markers sum the copies' card time by source. The names are PIX's plain events
//! (metadata 0, UTF-16 text).

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList;
use windows::core::Interface;

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_COPY_MARKS"))
}

/// An open event on a command list, ended when dropped.
pub(crate) struct Mark(Option<ID3D12GraphicsCommandList>);

/// Opens an event named `what` on `list` (nothing with the switch off) until the result is
/// dropped: hold it over the copy it names, on the same list.
pub(crate) fn copy(list: &impl Interface, what: &'static str) -> Mark {
    if !on() {
        return Mark(None);
    }
    let Ok(list) = list.cast::<ID3D12GraphicsCommandList>() else {
        return Mark(None);
    };
    let text: Vec<u16> = what.encode_utf16().chain([0]).collect();
    // SAFETY: an open list; the text is copied when recorded.
    unsafe { list.BeginEvent(0, Some(text.as_ptr().cast()), 2 * text.len() as u32) };
    Mark(Some(list))
}

impl Drop for Mark {
    fn drop(&mut self) {
        if let Some(list) = &self.0 {
            // SAFETY: the list the event was opened on, still open.
            unsafe { list.EndEvent() };
        }
    }
}
