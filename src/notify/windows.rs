//! Native Windows toast notifications using the same AppUserModelID as the shortcut.
use ::windows::core::{Result, HSTRING};
use ::windows::Data::Xml::Dom::XmlDocument;
use ::windows::Foundation::TypedEventHandler;
use ::windows::UI::Notifications::{ToastNotification, ToastNotificationManager as Manager};

use ffi::win32::APP_ID;

const GROUP: &str = "panes";

pub fn init() -> bool {
    Manager::CreateToastNotifierWithId(&APP_ID.into()).is_ok()
}

pub fn request_permission() {}

pub fn send(pane: usize, title: &str, body: &str) {
    let _ = show(pane, title, body);
}

fn show(pane: usize, title: &str, body: &str) -> Result<()> {
    let xml = XmlDocument::new()?;
    xml.LoadXml(
        &r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>"#.into(),
    )?;
    let fields = xml.GetElementsByTagName(&HSTRING::from("text"))?;
    for (index, value) in [title, body].iter().enumerate() {
        fields.Item(index as u32)?.SetInnerText(&HSTRING::from(*value))?;
    }
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    toast.SetTag(&pane.to_string().into())?;
    toast.SetGroup(&GROUP.into())?;
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        if let Some(click) = super::ON_CLICK.get() {
            click(pane);
        }
        Ok(())
    }))?;
    Manager::CreateToastNotifierWithId(&APP_ID.into())?.Show(&toast)
}

pub fn clear(pane: usize) {
    if let Ok(history) = Manager::History() {
        let _ = history.RemoveGroupedTagWithId(&pane.to_string().into(), &GROUP.into(), &APP_ID.into());
    }
}
