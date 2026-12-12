# eframe 0.36.2, patched for Genie

This is eframe 0.36.2 from crates.io with one change, in
`src/web/events.rs` (`install_touchend`): the app runs inside the
`touchend` event, as it already does inside `pointerup`.

Why: on a touch screen, egui counts a tap on a text field as a click only
when it sees the release from `touchend`. Unpatched, that release is handled
on the next animation frame, outside the touch event, so the hidden input
that the on-screen keyboard types into is focused too late. Phones and
tablets then refuse to open the keyboard. eframe 0.38.0 still has this.

To drop the patch, delete this folder and the `[patch.crates-io]` entry in
the top-level `Cargo.toml`, once an eframe release does the same.
