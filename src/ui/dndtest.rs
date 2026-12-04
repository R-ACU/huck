//! Drag-and-drop test hook (feature `testhooks` only, never shipped).
//!
//! `HUCK_TEST_DROP=<path>|<path>…` makes the UI process drag these files onto
//! its OWN main window, without the mouse: it builds the same shell data object
//! Explorer hands over (`CF_HDROP`, via `IShellItemArray` and `BHID_DataObject`),
//! takes the `IDropTarget` that winit registered for the main window
//! (`RegisterDragDrop` stores it in the window property `OleDropTargetInterface`)
//! and calls `DragEnter`, `DragOver` and `Drop` on it, at the window center.
//! That runs winit's drop handler, egui's hovered/dropped files and Huck's
//! drop logic exactly like a real drag from Explorer.
//!
//! Why not `DoDragDrop` from a separate tool: OLE picks the drop target from
//! the real cursor position (`WindowFromPoint`), so it would need the real mouse
//! and could hit any window under it. This hook only ever touches the window
//! it checked: same process id, title `Huck`, the HWND of our main viewport.
//!
//! Timing: `HUCK_TEST_DROP_DELAY` (ms after the main window exists, default
//! 1500), `HUCK_TEST_DROP_HOLD` (ms between enter and drop, default 800).
//! `HUCK_TEST_DROP_WHEN=friend` waits until a friend is selected (two-instance
//! run: the drop must go straight to them). Every step is written to stderr as
//! a trace line (`HUCK_TRACE=1`). `HUCK_TEST_DROP_TARGET=popup` drops onto the
//! tray popup instead (title `Huck popup <pid>`), once it is open (the service
//! opens it with `HUCK_TEST_POPUP`).

use super::link::trace;
use super::win::HWND;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::{POINTL, RECT};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{IDropTarget, DROPEFFECT, DROPEFFECT_COPY};
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{BHID_DataObject, SHCreateShellItemArrayFromIDLists, SHParseDisplayName};
use windows::Win32::UI::WindowsAndMessaging::{GetPropW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId};

enum Stage {
    Waiting,
    Hovering { target: IDropTarget, data: IDataObject, pt: POINTL, since: Instant },
    Done,
}

pub struct DropTest {
    paths: Vec<PathBuf>,
    delay: Duration,
    hold: Duration,
    ready_at: Option<Instant>,
    stage: Stage,
    /// Wait for a selected friend first.
    pub want_friend: bool,
    /// Drop onto the tray popup, not the main window.
    pub popup: bool,
}

impl DropTest {
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("HUCK_TEST_DROP").ok()?;
        let paths: Vec<PathBuf> = raw.split('|').filter(|s| !s.trim().is_empty()).map(PathBuf::from).collect();
        if paths.is_empty() {
            return None;
        }
        let ms = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        Some(Self {
            paths,
            delay: Duration::from_millis(ms("HUCK_TEST_DROP_DELAY", 1500)),
            hold: Duration::from_millis(ms("HUCK_TEST_DROP_HOLD", 800)),
            ready_at: None,
            stage: Stage::Waiting,
            want_friend: std::env::var("HUCK_TEST_DROP_WHEN").as_deref() == Ok("friend"),
            popup: std::env::var("HUCK_TEST_DROP_TARGET").as_deref() == Ok("popup"),
        })
    }

    /// Call once per pass after the main window exists. Returns true while the
    /// test still needs frames.
    pub fn step(&mut self, hwnd: Option<HWND>, ready: bool) -> bool {
        let Some(hwnd) = hwnd else { return true };
        if !ready && matches!(self.stage, Stage::Waiting) {
            self.ready_at = None;
            return true;
        }
        let ready = *self.ready_at.get_or_insert_with(Instant::now);
        match std::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Waiting => {
                if ready.elapsed() < self.delay {
                    self.stage = Stage::Waiting;
                    return true;
                }
                match self.enter(hwnd) {
                    Ok(st) => self.stage = st,
                    Err(e) => trace(&format!("dndtest error {e}")),
                }
                true
            }
            Stage::Hovering { target, data, pt, since } => {
                if since.elapsed() < self.hold {
                    let mut eff: DROPEFFECT = DROPEFFECT_COPY;
                    let _ = unsafe { target.DragOver(MK_LBUTTON, pt, &mut eff) };
                    self.stage = Stage::Hovering { target, data, pt, since };
                    return true;
                }
                let mut eff: DROPEFFECT = DROPEFFECT_COPY;
                let r = unsafe { target.Drop(&data, MK_LBUTTON, pt, &mut eff) };
                trace(&format!("dndtest drop {:?} effect {}", r.map(|_| "ok"), eff.0));
                false
            }
            Stage::Done => false,
        }
    }

    fn enter(&self, hwnd: HWND) -> windows::core::Result<Stage> {
        // 1. the target must be our own main window
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let mut buf = [0u16; 128];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        let want = if self.popup {
            format!("{} popup {}", huck::brand::APP_NAME, std::process::id())
        } else {
            huck::brand::APP_NAME.to_string()
        };
        let own = pid == std::process::id() && title == want;
        trace(&format!("dndtest target hwnd {:?} pid {pid} (own {}) title {title:?} ok {own}", hwnd.0, std::process::id()));
        if !own {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80070005u32 as i32)));
        }
        // 2. the drop target winit registered (RegisterDragDrop) for this window
        let prop = unsafe { GetPropW(hwnd, w!("OleDropTargetInterface")) };
        trace(&format!("dndtest registered drop target: {}", !prop.0.is_null()));
        if prop.0.is_null() {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80040100u32 as i32)));
        }
        let raw = prop.0;
        let target = unsafe { IDropTarget::from_raw_borrowed(&raw) }
            .cloned()
            .ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(0x80004003u32 as i32)))?;
        // 3. a shell data object for the files, like Explorer's
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::new();
        for p in &self.paths {
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            unsafe { SHParseDisplayName(&HSTRING::from(p.as_os_str()), None, &mut pidl, 0, None)? };
            pidls.push(pidl);
        }
        let consts: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| *p as *const _).collect();
        let arr = unsafe { SHCreateShellItemArrayFromIDLists(&consts) };
        for p in pidls {
            unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(p as *const _)) };
        }
        let data: IDataObject = unsafe { arr?.BindToHandler(None, &BHID_DataObject)? };
        // 4. enter at the window center (screen coordinates)
        let mut r = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut r)? };
        let pt = POINTL {
            x: (r.left + r.right) / 2,
            y: (r.top + r.bottom) / 2,
        };
        let mut eff: DROPEFFECT = DROPEFFECT_COPY;
        unsafe { target.DragEnter(&data, MK_LBUTTON, pt, &mut eff)? };
        trace(&format!("dndtest enter {} file(s) at {},{} effect {}", self.paths.len(), pt.x, pt.y, eff.0));
        Ok(Stage::Hovering {
            target,
            data,
            pt,
            since: Instant::now(),
        })
    }
}
