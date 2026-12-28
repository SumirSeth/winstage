//! Reading an app's controls through UI Automation.
//!
//! A window's whole tree comes back from one call, with every property this
//! needs already in it. If the app is too slow for that, or its tree too
//! large, the tree is read level by level until a limit is reached, so there
//! is always an answer.

use std::time::{Duration, Instant};

use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, SAFEARRAY,
        },
        UI::Accessibility::*,
    },
    core::{BSTR, Interface},
};
use winstage::Result;

/// The answer of UI Automation when the app did not return in time.
const TIMED_OUT: i32 = 0x8013_1505_u32 as i32;

/// How much of a tree is read.
#[derive(Clone, Copy)]
pub struct Limits {
    pub depth: u32,
    pub count: usize,
    pub time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            // Avalonia and WinUI put more than 40 wrappers around a control.
            depth: 250,
            // The time is what ends the reading of a large app.
            count: 50_000,
            time: Duration::from_millis(5000),
        }
    }
}

/// What UI Automation says about one element. Plain data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    /// Stays the same while the element lives.
    pub runtime: Vec<i32>,
    /// A `UIA_*ControlTypeId`.
    pub kind: i32,
    pub name: String,
    pub automation_id: String,
    pub class: String,
    /// On the desktop.
    pub rect: [i32; 4],
    pub enabled: bool,
    pub offscreen: bool,
    pub focused: bool,
    pub focusable: bool,
    pub password: bool,
    /// Its own window, or 0.
    pub hwnd: isize,
    pub value: Option<String>,
    pub read_only: bool,
    /// 0 off, 1 on, 2 in between.
    pub checked: Option<i32>,
    pub selected: Option<bool>,
    /// 0 collapsed, 1 expanded, 2 partly, 3 cannot expand.
    pub expanded: Option<i32>,
    pub range: Option<f64>,
    pub invocable: bool,
    pub depth: u32,
    pub parent: Option<usize>,
}

pub struct Node {
    pub item: Item,
    pub element: IUIAutomationElement,
}

#[derive(Default)]
pub struct Tree {
    /// Parents before their children.
    pub nodes: Vec<Node>,
    /// A limit was reached before the end.
    pub cut: bool,
    /// The app took longer over a request than it was given. An app does
    /// that while it is busy, also when its window still takes messages.
    pub late: bool,
}

pub struct Uia {
    automation: IUIAutomation,
    /// An element and everything below it.
    subtree: IUIAutomationCacheRequest,
    /// One element.
    single: IUIAutomationCacheRequest,
    everything: IUIAutomationCondition,
}

const PROPERTIES: [UIA_PROPERTY_ID; 19] = [
    UIA_RuntimeIdPropertyId,
    UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsKeyboardFocusablePropertyId,
    UIA_IsPasswordPropertyId,
    UIA_NativeWindowHandlePropertyId,
    UIA_ValueValuePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_RangeValueValuePropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
];

const PATTERNS: [UIA_PATTERN_ID; 6] = [
    UIA_InvokePatternId,
    UIA_ValuePatternId,
    UIA_RangeValuePatternId,
    UIA_ExpandCollapsePatternId,
    UIA_SelectionItemPatternId,
    UIA_TogglePatternId,
];

impl Uia {
    /// For the calling thread, which must already be attached to the app's desktop.
    /// For the desktop of this thread.
    pub fn new() -> Result<Self> {
        // Two threads on two desktops that start it at the same moment both
        // fail with "Unspecified error". One after the other, both work.
        let _turn = turn();
        Self::create()
    }

    fn create() -> Result<Self> {
        unsafe {
            // Fails harmlessly if the thread already has COM in another mode.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            let everything = automation.RawViewCondition()?;
            let request = |scope| -> Result<IUIAutomationCacheRequest> {
                let request = automation.CreateCacheRequest()?;
                for property in PROPERTIES {
                    request.AddProperty(property)?;
                }
                for pattern in PATTERNS {
                    request.AddPattern(pattern)?;
                }
                request.SetTreeScope(scope)?;
                request.SetTreeFilter(&everything)?;
                request.SetAutomationElementMode(AutomationElementMode_Full)?;
                Ok(request)
            };
            Ok(Self {
                subtree: request(TreeScope_Subtree)?,
                single: request(TreeScope_Element)?,
                everything,
                automation,
            })
        }
    }

    /// How long one call into the app may take.
    fn patience(&self, time: Duration) {
        let Ok(automation) = self.automation.cast::<IUIAutomation2>() else {
            return;
        };
        let ms = (time.as_millis() as u32).max(50);
        unsafe {
            let _ = automation.SetConnectionTimeout(ms);
            let _ = automation.SetTransactionTimeout(ms);
        }
    }

    /// Everything below a window, parents first.
    pub fn read(&self, hwnd: HWND, limits: &Limits) -> Tree {
        let _turn = turn();
        let start = Instant::now();
        let mut tree = Tree::default();
        // Most of the time for the fast way, the rest for the slow one. An app
        // that was busy with its start gets a second try, since the slow way
        // seldom reaches the end of a large tree.
        let tries = if limits.time >= Duration::from_secs(2) {
            2
        } else {
            1
        };
        for _ in 0..tries {
            let left = limits.time.saturating_sub(start.elapsed());
            if left < Duration::from_millis(200) {
                break;
            }
            let patience = if tries == 1 { left * 3 / 5 } else { left / 2 };
            self.patience(patience);
            let asked = Instant::now();
            let whole = unsafe {
                self.automation
                    .ElementFromHandleBuildCache(hwnd, &self.subtree)
            };
            match whole {
                Ok(root) => {
                    let got = asked.elapsed();
                    let mut read = Tree::default();
                    cached(&mut read, root, None, 0, limits);
                    // A busy app may answer when the time is up with its
                    // window alone. That is not a window without controls.
                    if read.nodes.len() <= 1 && got >= patience * 4 / 5 {
                        tree.late = true;
                        continue;
                    }
                    return read;
                }
                Err(cause) => tree.late |= cause.code().0 == TIMED_OUT,
            }
        }
        if limits.time.saturating_sub(start.elapsed()) < Duration::from_millis(200) {
            tree.cut = true;
            return tree;
        }
        // Level by level, each call short, until the time is up.
        self.patience(Duration::from_millis(400));
        let Ok(root) = (unsafe {
            self.automation
                .ElementFromHandleBuildCache(hwnd, &self.single)
        }) else {
            tree.cut = true;
            return tree;
        };
        tree.nodes.push(Node {
            item: item(&root, None, 0),
            element: root,
        });
        let mut next = 0;
        while next < tree.nodes.len() {
            let depth = tree.nodes[next].item.depth;
            if depth >= limits.depth
                || tree.nodes.len() >= limits.count
                || start.elapsed() >= limits.time
            {
                tree.cut = true;
                break;
            }
            let children = unsafe {
                tree.nodes[next].element.FindAllBuildCache(
                    TreeScope_Children,
                    &self.everything,
                    &self.single,
                )
            };
            match children {
                Ok(children) => {
                    for child in elements(&children) {
                        tree.nodes.push(Node {
                            item: item(&child, Some(next), depth + 1),
                            element: child,
                        });
                    }
                }
                Err(cause) => {
                    tree.cut = true;
                    tree.late |= cause.code().0 == TIMED_OUT;
                }
            }
            next += 1;
        }
        tree
    }

    /// An element as it is now.
    pub fn refresh(&self, element: &IUIAutomationElement) -> Result<Item> {
        let _turn = turn();
        self.patience(Duration::from_millis(1000));
        let fresh = unsafe { element.BuildUpdatedCache(&self.single)? };
        Ok(item(&fresh, None, 0))
    }
}

/// Several apps in one process take turns: Windows keeps one set of time
/// limits for the whole process, and one app's short limit would cut off
/// what another app is still reading.
fn turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|error| error.into_inner())
}

fn elements(array: &IUIAutomationElementArray) -> Vec<IUIAutomationElement> {
    let length = unsafe { array.Length() }.unwrap_or(0);
    (0..length)
        .filter_map(|index| unsafe { array.GetElement(index) }.ok())
        .collect()
}

/// Walks a tree that is already here, in document order.
fn cached(
    tree: &mut Tree,
    element: IUIAutomationElement,
    parent: Option<usize>,
    depth: u32,
    limits: &Limits,
) {
    if tree.nodes.len() >= limits.count {
        tree.cut = true;
        return;
    }
    let children = unsafe { element.GetCachedChildren() }.ok();
    let index = tree.nodes.len();
    tree.nodes.push(Node {
        item: item(&element, parent, depth),
        element,
    });
    let Some(children) = children else {
        return;
    };
    if depth >= limits.depth {
        tree.cut |= unsafe { children.Length() }.unwrap_or(0) > 0;
        return;
    }
    for child in elements(&children) {
        cached(tree, child, Some(index), depth + 1, limits);
    }
}

fn text(value: windows::core::Result<BSTR>) -> String {
    value.map(|text| text.to_string()).unwrap_or_default()
}

/// Reads what the cache request asked for. No call leaves this process.
fn item(element: &IUIAutomationElement, parent: Option<usize>, depth: u32) -> Item {
    unsafe {
        let flag = |value: windows::core::Result<windows::core::BOOL>| {
            value.is_ok_and(|value| value.as_bool())
        };
        let rect = element.CachedBoundingRectangle().unwrap_or_default();
        let value = element
            .GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok();
        let toggle = element
            .GetCachedPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            .ok();
        let selection = element
            .GetCachedPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            .ok();
        let expand = element
            .GetCachedPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            .ok();
        let range = element
            .GetCachedPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
            .ok();
        let invoke = element
            .GetCachedPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .ok();
        Item {
            runtime: runtime_id(element),
            kind: element.CachedControlType().map_or(0, |kind| kind.0),
            name: text(element.CachedName()),
            automation_id: text(element.CachedAutomationId()),
            class: text(element.CachedClassName()),
            rect: [rect.left, rect.top, rect.right, rect.bottom],
            enabled: flag(element.CachedIsEnabled()),
            offscreen: flag(element.CachedIsOffscreen()),
            focused: flag(element.CachedHasKeyboardFocus()),
            focusable: flag(element.CachedIsKeyboardFocusable()),
            password: flag(element.CachedIsPassword()),
            hwnd: element
                .CachedNativeWindowHandle()
                .map_or(0, |hwnd| hwnd.0 as isize),
            read_only: value
                .as_ref()
                .is_some_and(|value| flag(value.CachedIsReadOnly())),
            value: value.and_then(|value| value.CachedValue().ok().map(|text| text.to_string())),
            checked: toggle.and_then(|toggle| toggle.CachedToggleState().ok().map(|state| state.0)),
            selected: selection.and_then(|item| {
                item.CachedIsSelected()
                    .ok()
                    .map(|selected| selected.as_bool())
            }),
            expanded: expand
                .and_then(|expand| expand.CachedExpandCollapseState().ok().map(|state| state.0)),
            range: range.and_then(|range| range.CachedValue().ok()),
            invocable: invoke.is_some(),
            depth,
            parent,
        }
    }
}

fn runtime_id(element: &IUIAutomationElement) -> Vec<i32> {
    #[link(name = "oleaut32")]
    unsafe extern "system" {
        fn SafeArrayDestroy(array: *mut SAFEARRAY) -> i32;
    }
    unsafe {
        let Ok(array) = element.GetRuntimeId() else {
            return Vec::new();
        };
        if array.is_null() {
            return Vec::new();
        }
        let length = (*array).rgsabound[0].cElements as usize;
        let id = if (*array).cDims == 1 && (*array).cbElements == 4 && !(*array).pvData.is_null() {
            std::slice::from_raw_parts((*array).pvData.cast::<i32>(), length).to_vec()
        } else {
            Vec::new()
        };
        SafeArrayDestroy(array);
        id
    }
}
