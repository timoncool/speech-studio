use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{State, WebviewWindow};

use super::Shell;

pub(super) const COMMAND: &str = "acting_settings";
const MAIN_WINDOW: &str = "main";
const WINDOW_ONLY: &str = "acting_window_only";
const UNAVAILABLE: &str = "acting_unavailable";
const RESPONSE: &str = "acting_response";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Modes {
    m1: bool,
    m2: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    supported: Modes,
    current: Modes,
    pending: Modes,
    restart_required: bool,
}

impl Snapshot {
    fn parse(value: Value) -> Result<Self, String> {
        serde_json::from_value(value).map_err(|_| RESPONSE.to_owned())
    }
}

fn remote_scope() -> tauri::utils::url::UrlPattern {
    "http://127.0.0.1:*".parse().expect("фиксированная область IPC должна быть корректным URL pattern")
}

fn allow_command(authority: &mut tauri::ipc::RuntimeAuthority) {
    authority.__allow_command(
        COMMAND.to_owned(),
        tauri::utils::acl::ExecutionContext::Remote { url: remote_scope() },
    );
}

pub(super) fn authorize<R: tauri::Runtime>(context: &mut tauri::Context<R>) {
    allow_command(context.runtime_authority_mut());
}

fn is_main_origin(url: &tauri::Url, port: u16) -> bool {
    port != 0
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port_or_known_default() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
}

async fn authorize_call<F, Fut>(
    label: &str,
    current_url: Result<tauri::Url, String>,
    port: u16,
    update: Option<Value>,
    author: F,
) -> Result<Snapshot, String>
where
    F: FnOnce(Option<Value>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>> + Send,
{
    if label != MAIN_WINDOW {
        return Err(WINDOW_ONLY.to_owned());
    }
    let url = current_url.map_err(|_| UNAVAILABLE.to_owned())?;
    if !is_main_origin(&url, port) {
        return Err(WINDOW_ONLY.to_owned());
    }
    author(update).await.and_then(Snapshot::parse)
}

// The main page is served over loopback HTTP, so Tauri treats it as remote.
// The runtime ACL opens only this one command; this handler then verifies the
// native window identity and lets the embedded server prove it owns the route.
#[tauri::command(rename = "acting_settings")]
pub(super) async fn author(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    settings: Option<Value>,
) -> Result<Snapshot, String> {
    let port = shell.port.load(Ordering::SeqCst);
    authorize_call(
        window.label(),
        window.url().map_err(|error| error.to_string()),
        port,
        settings,
        speech_server::service::author_acting_settings,
    )
    .await
}

pub(super) fn main_bridge_script() -> &'static str {
    r#"
(() => {
  if (window.top !== window) return;
  const internals = window.__TAURI_INTERNALS__;
  if (!internals || typeof internals.invoke !== "function") {
    throw new Error("acting settings require Tauri IPC");
  }
  const invoke = internals.invoke;
  const read = () => invoke("acting_settings", {});
  const save = (settings) => invoke("acting_settings", { settings });
  let connecting = false;
  const connect = () => {
    if (connecting) return;
    if (window.location.protocol !== "http:" || window.location.hostname !== "127.0.0.1") return;
    connecting = true;
    const moduleUrl = new URL("assets/acting-editor.js", `${window.location.origin}/`).href;
    import(moduleUrl)
      .then((editor) => editor.connectActing({ read, save }))
      .catch((error) => console.error("acting settings bridge unavailable:", error instanceof Error ? error.name : "unknown"));
  };
  connect();
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", connect, { once: true });
  }
})();
"#
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::{Cell, RefCell};
    use tauri::ipc::Origin;
    use tauri::utils::acl::resolved::Resolved;

    fn url(value: &str) -> tauri::Url {
        value.parse().expect("тестовый URL должен разбираться")
    }

    fn modes(m1: bool, m2: bool) -> Modes {
        Modes { m1, m2 }
    }

    fn snapshot(current: Modes, pending: Modes, restart_required: bool) -> Snapshot {
        Snapshot {
            supported: modes(true, false),
            current,
            pending,
            restart_required,
        }
    }

    fn value_of(snapshot: &Snapshot) -> Value {
        serde_json::to_value(snapshot).expect("Snapshot должен сериализоваться")
    }

    fn call<F>(
        label: &str,
        current_url: Result<tauri::Url, String>,
        port: u16,
        settings: Option<Value>,
        service: F,
    ) -> Result<Snapshot, String>
    where
        F: FnOnce(Option<Value>) -> Result<Value, String>,
    {
        tauri::async_runtime::block_on(authorize_call(
            label,
            current_url,
            port,
            settings,
            |update| std::future::ready(service(update)),
        ))
    }

    #[derive(Clone)]
    struct FakeService {
        current: Modes,
        pending: Modes,
        available: bool,
        calls: Vec<Option<Value>>,
    }

    impl FakeService {
        fn new() -> Self {
            Self {
                current: modes(false, false),
                pending: modes(false, false),
                available: true,
                calls: Vec::new(),
            }
        }

        fn answer(&mut self, update: Option<Value>) -> Result<Value, String> {
            self.calls.push(update.clone());
            if !self.available {
                return Err(UNAVAILABLE.to_owned());
            }
            if let Some(value) = update {
                let choice: Modes = serde_json::from_value(value).map_err(|_| "acting_invalid")?;
                if choice.m2 {
                    return Err("acting_unsupported".to_owned());
                }
                self.pending = choice;
            }
            let restart_required = self.current != self.pending;
            Ok(value_of(&snapshot(self.current, self.pending, restart_required)))
        }

        fn restart(&mut self) {
            self.current = self.pending;
        }
    }

    #[test]
    fn only_the_owned_main_window_on_the_own_origin_reaches_the_service() {
        let mut service = FakeService::new();
        let initial = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.answer(update),
        )
        .unwrap();
        assert_eq!(initial, snapshot(modes(false, false), modes(false, false), false));
        assert_eq!(service.calls.len(), 1);

        for (label, address, port) in [
            ("widget", "http://127.0.0.1:8797/", 8797),
            ("other", "http://127.0.0.1:8797/", 8797),
            (MAIN_WINDOW, "http://127.0.0.1:8798/", 8797),
            (MAIN_WINDOW, "http://localhost:8797/", 8797),
            (MAIN_WINDOW, "https://127.0.0.1:8797/", 8797),
            (MAIN_WINDOW, "http://127.0.0.1.evil.example:8797/", 8797),
            (MAIN_WINDOW, "http://user@127.0.0.1:8797/", 8797),
            (MAIN_WINDOW, "http://127.0.0.1:8797/", 0),
        ] {
            let touched = Cell::new(false);
            let refused = call(
                label,
                Ok(url(address)),
                port,
                Some(json!({"m1":true,"m2":false})),
                |_| {
                    touched.set(true);
                    Ok(Value::Null)
                },
            );
            assert_eq!(refused, Err(WINDOW_ONLY.to_owned()), "{label} {address}");
            assert!(!touched.get(), "запрос не должен дойти до сервиса: {label} {address}");
        }

        let touched = Cell::new(false);
        let missing_url = call(MAIN_WINDOW, Err("url unavailable".into()), 8797, None, |_| {
            touched.set(true);
            Ok(Value::Null)
        });
        assert_eq!(missing_url, Err(UNAVAILABLE.to_owned()));
        assert!(!touched.get());
    }

    #[test]
    fn saved_choice_stays_pending_until_a_separate_restart() {
        let service = RefCell::new(FakeService::new());

        let initial = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(initial, snapshot(modes(false, false), modes(false, false), false));

        let chosen = json!({"m1":true,"m2":false});
        let saved = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            Some(chosen.clone()),
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(saved, snapshot(modes(false, false), modes(true, false), true));
        let serialized = serde_json::to_value(&saved).unwrap();
        let object = serialized.as_object().unwrap();
        assert_eq!(object.len(), 4);
        for field in ["supported", "current", "pending", "restart_required"] {
            assert!(object.contains_key(field));
        }
        assert_eq!(service.borrow().calls, [None, Some(chosen)]);

        let pending = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(pending, snapshot(modes(false, false), modes(true, false), true));
        assert_eq!(service.borrow().current, modes(false, false));

        service.borrow_mut().restart();
        let restarted = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(restarted, snapshot(modes(true, false), modes(true, false), false));
        assert_eq!(service.borrow().calls.len(), 4);
    }

    #[test]
    fn an_attached_service_without_its_own_authorization_reports_unavailable() {
        let service = RefCell::new(FakeService::new());
        service.borrow_mut().available = false;
        let chosen = json!({"m1":true,"m2":false});
        let answer = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            Some(chosen.clone()),
            |update| service.borrow_mut().answer(update),
        );
        assert_eq!(answer, Err(UNAVAILABLE.to_owned()));
        assert_eq!(service.borrow().calls, [Some(chosen)]);
        assert_eq!(service.borrow().current, modes(false, false));
        assert_eq!(service.borrow().pending, modes(false, false));
    }

    #[test]
    fn missing_or_malformed_answers_fail_closed_and_keep_the_active_mode() {
        let valid = json!({
            "supported": {"m1":true,"m2":false},
            "current": {"m1":false,"m2":false},
            "pending": {"m1":false,"m2":false},
            "restart_required": false
        });
        let mut missing_restart = valid.clone();
        let _ = missing_restart.as_object_mut().unwrap().remove("restart_required");
        let mut extra = valid.clone();
        extra["extra"] = json!(true);
        let mut wrong_type = valid.clone();
        wrong_type["current"]["m1"] = json!("false");

        let service = RefCell::new(FakeService::new());
        for response in [Value::Null, json!({}), missing_restart, extra, wrong_type] {
            let answer = call(
                MAIN_WINDOW,
                Ok(url("http://127.0.0.1:8797/")),
                8797,
                None,
                |_| Ok(response.clone()),
            );
            assert_eq!(answer, Err(RESPONSE.to_owned()));
            assert_eq!(service.borrow().current, modes(false, false));
            assert_eq!(service.borrow().pending, modes(false, false));
        }

        for code in [RESPONSE, "acting_read", "acting_write", UNAVAILABLE] {
            let answer = call(
                MAIN_WINDOW,
                Ok(url("http://127.0.0.1:8797/")),
                8797,
                Some(json!({"m1":true,"m2":false})),
                |_| Err(code.to_owned()),
            );
            assert_eq!(answer, Err(code.to_owned()));
            assert_eq!(service.borrow().current, modes(false, false));
            assert_eq!(service.borrow().pending, modes(false, false));
        }
    }

    #[test]
    fn runtime_scope_opens_only_the_fixed_command_for_loopback_http() {
        let mut authority = tauri::runtime_authority!(
            std::collections::BTreeMap::new(),
            Resolved::default()
        );
        allow_command(&mut authority);
        let remote = |address: &str| Origin::Remote { url: url(address) };
        assert!(authority
            .resolve_access(COMMAND, MAIN_WINDOW, MAIN_WINDOW, &remote("http://127.0.0.1:8797/"))
            .is_some());
        assert!(authority
            .resolve_access("other_command", MAIN_WINDOW, MAIN_WINDOW, &remote("http://127.0.0.1:8797/"))
            .is_none());
        assert!(authority
            .resolve_access(COMMAND, MAIN_WINDOW, MAIN_WINDOW, &remote("http://localhost:8797/"))
            .is_none());
        assert!(authority
            .resolve_access(COMMAND, MAIN_WINDOW, MAIN_WINDOW, &remote("https://127.0.0.1:8797/"))
            .is_none());
        assert!(authority
            .resolve_access(COMMAND, MAIN_WINDOW, MAIN_WINDOW, &Origin::Local)
            .is_none());
    }

    #[test]
    fn main_bridge_exposes_only_the_stable_module_and_fixed_command() {
        let script = main_bridge_script();
        assert!(script.contains("window.top !== window"));
        assert!(script.contains("assets/acting-editor.js"));
        assert!(script.contains("connectActing"));
        assert!(script.contains(r#"invoke("acting_settings", {})"#));
        assert!(script.contains(r#"invoke("acting_settings", { settings })"#));
        for forbidden in [
            "localStorage",
            "sessionStorage",
            "clipboard",
            "URLSearchParams",
            "document.cookie",
            "fetch(",
            "XMLHttpRequest",
            "WebSocket",
            "window.open",
            "http://",
            "https://",
            "token",
            "secret",
            "x-speech-window",
        ] {
            assert!(!script.contains(forbidden), "мост не должен содержать {forbidden}");
        }
    }

    #[test]
    fn run_wires_the_scope_and_bridge_only_into_the_main_editor() {
        let (production, _) = include_str!("lib.rs").split_once("#[cfg(test)]").unwrap();
        let (before_run, run) = production.split_once("pub fn run()").unwrap();
        assert!(production.contains("mod acting_settings;"));
        assert!(run.contains("acting_settings::authorize(&mut context)"));
        assert!(run.contains(".invoke_handler(tauri::generate_handler![acting_settings::author])"));

        let (_, widget_fn) = before_run.split_once("fn open_talk_widget(").unwrap();
        let (_, widget_builder) = widget_fn.split_once("WebviewWindowBuilder::new(").unwrap();
        let (widget_builder, _) = widget_builder.split_once(".build()").unwrap();
        assert!(widget_builder.contains(".initialization_script(runtime_version_script(service::app_version()))"));
        assert!(!widget_builder.contains("acting_settings"));

        let (_, run_builder) = run.split_once("WebviewWindowBuilder::new(").unwrap();
        let (main_builder, _) = run_builder.split_once(".build()").unwrap();
        assert!(main_builder.contains(".initialization_script(runtime_version_script(service::app_version()))"));
        assert!(main_builder.contains(".initialization_script(acting_settings::main_bridge_script())"));
    }
}
