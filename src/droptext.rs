//! Web addresses dragged from a browser. GPUI's drop target only takes files,
//! so this wraps it: file drags go to GPUI, text drags holding a URL come here.

use std::cell::Cell;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, IDropTarget, IDropTarget_Impl,
    RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::WindowsAndMessaging::GetPropW;
use windows::core::{Interface, Ref, implement, w};

#[implement(IDropTarget)]
struct Target {
    inner: IDropTarget,
    urls: UnboundedSender<String>,
    ours: Cell<bool>,
}

/// The dragged text, if it is a single web address.
fn url_of(data: &IDataObject) -> Option<String> {
    let format = FORMATETC {
        cfFormat: CF_UNICODETEXT.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: the medium is ours until released; reading stops at its size.
    let text = unsafe {
        let mut medium = data.GetData(&format).ok()?;
        let handle = medium.u.hGlobal;
        let start = GlobalLock(handle) as *const u16;
        let text = (!start.is_null()).then(|| {
            let units = std::slice::from_raw_parts(start, GlobalSize(handle) / 2);
            let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
            String::from_utf16_lossy(&units[..end])
        });
        let _ = GlobalUnlock(handle);
        ReleaseStgMedium(&mut medium);
        text?
    };
    address(&text)
}

fn address(text: &str) -> Option<String> {
    let text = text.trim();
    (crate::launcher::is_url(text) && !text.contains(char::is_whitespace)).then(|| text.to_string())
}

impl Target_Impl {
    /// Shows a drop cursor the source allows; browsers may only offer "link".
    fn accept(effect: *mut DROPEFFECT) {
        // SAFETY: OLE passes a valid in/out pointer holding the allowed effects.
        unsafe {
            *effect = if (*effect).0 & DROPEFFECT_COPY.0 != 0 {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_LINK
            };
        }
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let ours = data.as_ref().and_then(url_of).is_some();
        self.ours.set(ours);
        if ours {
            Target_Impl::accept(effect);
            return Ok(());
        }
        // SAFETY: forwarding OLE's own arguments.
        unsafe { self.inner.DragEnter(data.as_ref(), keys, *pt, effect) }
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        if self.ours.get() {
            Target_Impl::accept(effect);
            return Ok(());
        }
        // SAFETY: as above.
        unsafe { self.inner.DragOver(keys, *pt, effect) }
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        if self.ours.replace(false) {
            return Ok(());
        }
        // SAFETY: as above.
        unsafe { self.inner.DragLeave() }
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        if self.ours.replace(false) {
            Target_Impl::accept(effect);
            if let Some(url) = data.as_ref().and_then(url_of) {
                let _ = self.urls.unbounded_send(url);
            }
            return Ok(());
        }
        // SAFETY: as above.
        unsafe { self.inner.Drop(data.as_ref(), keys, *pt, effect) }
    }
}

/// Wraps the window's drop target. None if the window has none yet.
pub fn install(window: HWND) -> Option<UnboundedReceiver<String>> {
    let (urls, receiver) = unbounded();
    // SAFETY: OLE keeps the registered interface pointer in this window property;
    // cloning adds our own reference before the registration is revoked.
    unsafe {
        let raw = GetPropW(window, w!("OleDropTargetInterface")).0;
        let inner = IDropTarget::from_raw_borrowed(&raw)?.clone();
        let target: IDropTarget = Target {
            inner: inner.clone(),
            urls,
            ours: Cell::new(false),
        }
        .into();
        RevokeDragDrop(window).ok()?;
        if RegisterDragDrop(window, &target).is_err() {
            let _ = RegisterDragDrop(window, &inner);
            return None;
        }
    }
    Some(receiver)
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::{GlobalFree, POINTL};
    use windows::Win32::System::Com::{
        DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::{
        CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, IDropTarget,
        IDropTarget_Impl, OleInitialize, RegisterDragDrop, RevokeDragDrop,
    };
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::Shell::SHCreateDataObject;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetPropW, WINDOW_EX_STYLE, WS_POPUP,
    };
    use windows::core::{Interface, Ref, implement, w};

    #[implement(IDropTarget)]
    struct Nothing;

    #[allow(non_snake_case)]
    impl IDropTarget_Impl for Nothing_Impl {
        fn DragEnter(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn DragOver(
            &self,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn DragLeave(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn Drop(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            Ok(())
        }
    }

    fn text_object(text: &str) -> IDataObject {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        // SAFETY: the block is sized for the text and handed to the data object.
        unsafe {
            let data: IDataObject = SHCreateDataObject(None, None, None).unwrap();
            let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2).unwrap();
            let to = GlobalLock(memory) as *mut u16;
            to.copy_from_nonoverlapping(units.as_ptr(), units.len());
            let _ = GlobalUnlock(memory);
            let format = FORMATETC {
                cfFormat: CF_UNICODETEXT.0,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let medium = STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: memory },
                pUnkForRelease: Default::default(),
            };
            if data.SetData(&format, &medium, true).is_err() {
                let _ = GlobalFree(Some(memory));
                panic!("SetData");
            }
            data
        }
    }

    #[test]
    fn a_dropped_address_arrives() {
        // SAFETY: a window of this thread, destroyed at the end.
        unsafe {
            let _ = OleInitialize(None);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let inner: IDropTarget = Nothing.into();
            RegisterDragDrop(window, &inner).unwrap();
            let mut urls = super::install(window).expect("wraps the registered target");
            let raw = GetPropW(window, w!("OleDropTargetInterface")).0;
            let target = IDropTarget::from_raw_borrowed(&raw).unwrap().clone();
            let data = text_object("https://a.example/x");
            let mut effect = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);
            let at = POINTL::default();
            let keys = MODIFIERKEYS_FLAGS(0);
            target.DragEnter(&data, keys, at, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_COPY);
            target.Drop(&data, keys, at, &mut effect).unwrap();
            assert_eq!(urls.try_recv().ok().as_deref(), Some("https://a.example/x"));
            RevokeDragDrop(window).unwrap();
            DestroyWindow(window).unwrap();
        }
    }

    #[test]
    fn takes_only_single_addresses() {
        assert_eq!(
            super::address(" https://a.example/x \n").as_deref(),
            Some("https://a.example/x")
        );
        assert_eq!(super::address("看 https://a.example"), None);
        assert_eq!(super::address("https://a.example and more"), None);
    }
}
