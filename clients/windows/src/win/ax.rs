//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use freefall_client_core::backend::{Accessibility, AxAction};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_WindowIsModalPropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_HasKeyboardFocusPropertyId,
};
use windows::core::BSTR;

use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_ClassNamePropertyId.0 == property::CLASS_NAME);
    assert!(UIA_WindowIsModalPropertyId.0 == property::WINDOW_IS_MODAL);
    assert!(UIA_IsDialogPropertyId.0 == property::IS_DIALOG);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(e: &IUIAutomationElement, id: i32) -> bool {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValue(UIA_PROPERTY_ID(id)) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

pub struct WinAx {
    foreground_only: bool,
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    protected_focus: bool,
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
}

impl WinAx {
    pub fn foreground_only(mut self, enabled: bool) -> Self {
        self.foreground_only = enabled;
        self
    }

    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            for id in [UIA_SelectionItemIsSelectedPropertyId, UIA_HasKeyboardFocusPropertyId] {
                cache.AddProperty(id).map_err(err("cache selection"))?;
            }
            for id in property::DIALOG {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            Ok(WinAx {
                background,
                foreground_only: false,
                uia,
                cache,
                protected_focus: false,
                store: Vec::new(),
                last: Vec::new(),
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                class_name: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                is_dialog: cached_bool(e, property::IS_DIALOG),
                is_modal: cached_bool(e, property::WINDOW_IS_MODAL),
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            if (is_password || under_password) && cached_bool(e, UIA_HasKeyboardFocusPropertyId.0) {
                self.protected_focus = true;
            }
            self.store.push(e.clone());
            if uia::reads_value(control_type, is_password, under_password)
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

// UIA runtime IDs survive renames and disambiguate duplicate titles.
fn runtime_id(e: &IUIAutomationElement) -> Option<Vec<i32>> {
    use windows::Win32::System::Ole::*;
    unsafe {
        let array = e.GetRuntimeId().ok()?;
        if array.is_null() { return None; }
        let result = (|| {
            if SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 4 { return None; }
            let lo = SafeArrayGetLBound(array, 1).ok()?;
            let hi = SafeArrayGetUBound(array, 1).ok()?;
            if !(0..64).contains(&hi.checked_sub(lo)?) { return None; }
            (lo..=hi).map(|index| {
                let mut value = 0i32;
                SafeArrayGetElement(array, &index, (&mut value as *mut i32).cast()).ok()?;
                Some(value)
            }).collect()
        })();
        let _ = SafeArrayDestroy(array);
        result
    }
}

fn has_dialog(node: &UiaElement) -> bool {
    node.is_modal || node.is_dialog || node.children.iter().any(has_dialog)
}

fn strip_items(node: &UiaElement, items: &mut Vec<usize>) {
    use windows::Win32::UI::Accessibility::*;
    if node.control_type == UIA_DocumentControlTypeId.0 { return; }
    if node.control_type == UIA_TabItemControlTypeId.0 { items.push(node.handle); return; }
    for child in &node.children { strip_items(child, items); }
}

impl Accessibility for WinAx {
    fn guide(
        &self,
        line: &str,
        mapping: &freefall_client_core::plan::Mapping,
        target: TargetBinding,
    ) -> Result<Option<String>, String> {
        super::overlay::show(line, mapping, target, &self.last)
    }

    fn tabs(&self) -> Vec<(String, bool, Vec<i32>)> {
        if self.last.len() != 1 || self.store.len() == MAX_NODES || has_dialog(&self.last[0]) { return vec![]; }
        let mut items = Vec::new();
        strip_items(&self.last[0], &mut items);
        items.into_iter().map(|idx| unsafe {
            let e = &self.store[idx];
            if e.CachedIsPassword().ok()?.as_bool() { return None; }
            Some((e.CachedName().ok()?.to_string(), cached_bool(e, UIA_SelectionItemIsSelectedPropertyId.0), runtime_id(e)?))
        }).collect::<Option<Vec<_>>>().unwrap_or_default()
    }

    fn select_tab(&self, id: &[i32]) -> Result<(), &'static str> {
        use windows::Win32::UI::Accessibility::*;
        let mut items = Vec::new();
        strip_items(self.last.first().ok_or("No browser strip.")?, &mut items);
        for idx in items {
            let e = &self.store[idx];
            if runtime_id(e).as_deref() == Some(id) {
                return unsafe { e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|pattern| pattern.Select()) }.map_err(|_| "Cannot select that tab.");
            }
        }
        Err("Tab changed. Retry.")
    }

    fn keyboard_focus(&self) -> Option<(Vec<i32>, String, String)> {
        if self.protected_focus { return Some((vec![], "password".into(), String::new())); }
        let mut focused = self.store.iter().filter(|e| unsafe { cached_bool(e, UIA_HasKeyboardFocusPropertyId.0) });
        let e = focused.next()?;
        if focused.next().is_some() { return None; }
        unsafe {
            if e.CachedIsPassword().ok()?.as_bool() {
                return Some((vec![], "password".into(), String::new()));
            }
            let role = crate::uia::role(e.CachedControlType().ok()?.0);
            Some((runtime_id(e)?, role.into(), e.CachedName().ok()?.to_string()))
        }
    }

    fn approval_selection(&self) -> Vec<(usize, bool, String)> {
        // SAFETY: only cached properties of the last bound tree. Never read field values.
        self.store.iter().enumerate().filter_map(|(index, e)| unsafe {
            let selected = cached_bool(e, UIA_SelectionItemIsSelectedPropertyId.0);
            let focused = cached_bool(e, UIA_HasKeyboardFocusPropertyId.0);
            if (!selected && !focused) || e.CachedIsPassword().ok()?.as_bool() { return None; }
            Some((index, selected, e.CachedName().ok()?.to_string()))
        }).collect()
    }

    fn foreground(&self) -> Option<(TargetBinding, isize)> {
        // SAFETY: read-only foreground window lookup.
        let hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint, MonitorFromWindow};
        // SAFETY: do not read an app on a different monitor from the shared primary display.
        unsafe {
            let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTONULL);
            if primary.0.is_null() || MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) != primary {
                return None;
            }
        }
        let pid = probe::owner_of(hwnd).0;
        if super::bar::active() && pid == std::process::id() { return None; }
        let start_time = probe::start_time(pid)?;
        Some((TargetBinding { pid, start_time }, hwnd.0 as isize))
    }

    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.protected_focus = false;
        self.store.clear();
        self.last.clear();
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        // File Explorer's desktop and taskbars are left out (winlist::ax_windows).
        let windows = probe::windows();
        let classes: Vec<(isize, String)> = winlist::paint_order(&windows, target)
            .into_iter()
            .rev()
            .map(|(hwnd, _)| (hwnd, probe::class_name(probe::hwnd(hwnd))))
            .collect();
        let classes: Vec<(isize, &str)> = classes.iter().map(|(h, c)| (*h, c.as_str())).collect();
        for hwnd in winlist::ax_windows(&classes) {
            if self.foreground_only && self.foreground() != Some((target, hwnd)) {
                continue;
            }
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        macro_rules! pattern {
            ($interface:ty, $id:expr) => {
                live.GetCurrentPatternAs::<$interface>($id)
                    .map_err(|error| format!("uia: unavailable: {}: {error}", act.via()))?
            };
        }
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => pattern!(IUIAutomationInvokePattern, UIA_InvokePatternId).Invoke(),
                UiaAct::Toggle => pattern!(IUIAutomationTogglePattern, UIA_TogglePatternId).Toggle(),
                UiaAct::Select => pattern!(IUIAutomationSelectionItemPattern, UIA_SelectionItemPatternId).Select(),
                UiaAct::Expand => pattern!(IUIAutomationExpandCollapsePattern, UIA_ExpandCollapsePatternId).Expand(),
                UiaAct::DefaultAction => pattern!(IUIAutomationLegacyIAccessiblePattern, UIA_LegacyIAccessiblePatternId).DoDefaultAction(),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => pattern!(IUIAutomationValuePattern, UIA_ValuePatternId).SetValue(&BSTR::from(v.as_str())),
            }
        }
        .map_err(|error| format!("uia: act: {}: {error}; action may have occurred", act.via()))?;
        Ok(act.via())
    }
}

#[test]
fn document_tabs_are_not_browser_tabs_and_dialogs_block_closing() {
    use windows::Win32::UI::Accessibility::*;
    let tab = |handle| UiaElement { handle, control_type:UIA_TabItemControlTypeId.0, ..Default::default() };
    let mut root = UiaElement { children: vec![tab(1), UiaElement {
        control_type:UIA_DocumentControlTypeId.0, children:vec![tab(3)], ..Default::default()
    }], ..Default::default() };
    let mut items = Vec::new();
    strip_items(&root, &mut items);
    assert_eq!(items, vec![1]);
    assert!(!has_dialog(&root));
    root.children[1].is_dialog = true;
    assert!(has_dialog(&root));
}
