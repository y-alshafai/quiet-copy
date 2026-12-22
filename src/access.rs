//! Screen readers: the window is drawn by hand, so each selection and message is announced through UI Automation.
#![allow(non_upper_case_globals)] // names come from the Windows headers
use windows::core::{implement, Result, BSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;

#[implement(IRawElementProviderSimple)]
struct Window(isize); // the window handle
impl IRawElementProviderSimple_Impl for Window_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> { Ok(ProviderOptions_ServerSideProvider) }
    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<windows::core::IUnknown> { Err(windows::core::Error::empty()) }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(match id {
            UIA_NamePropertyId => VARIANT::from("Quiet Copy, clipboard history"),
            UIA_ControlTypePropertyId => VARIANT::from(UIA_WindowControlTypeId.0),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> { unsafe { UiaHostProviderFromHwnd(HWND(self.0 as *mut _)) } }
}
pub fn provider(hwnd: HWND, w: WPARAM, l: LPARAM) -> LRESULT { let p: IRawElementProviderSimple = Window(hwnd.0 as isize).into(); unsafe { UiaReturnRawElementProvider(hwnd, w, l, &p) } }
pub fn announce(hwnd: HWND, text: &str) {
    unsafe {
        if !UiaClientsAreListening().as_bool() { return; }
        let p: IRawElementProviderSimple = Window(hwnd.0 as isize).into();
        let _ = UiaRaiseNotificationEvent(&p, NotificationKind_Other, NotificationProcessing_MostRecent, &BSTR::from(text), &BSTR::from("quiet-copy"));
    }
}
