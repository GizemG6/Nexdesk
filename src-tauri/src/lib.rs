mod capture;
mod host;
mod identity;
mod input;
mod protocol;
mod relay;
mod secure;
mod viewer;

/// Relay wire format, shared with the relay server crate.
#[path = "../../relay/src/proto.rs"]
mod relay_proto;

use serde::Serialize;
use std::sync::Mutex;
use tauri::{ipc::Channel, ipc::InvokeResponseBody, AppHandle, Manager, State};

#[derive(Default)]
struct AppState {
    /// LAN acceptor, session loop and relay link of the running share.
    host: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    viewer: Mutex<Option<viewer::ViewerConn>>,
}

#[derive(Serialize)]
struct HostInfo {
    addresses: Vec<String>,
    port: u16,
    password: String,
    /// Device ID for connections through the relay (None when no relay is set).
    id: Option<String>,
}

/// This machine's IPv4 addresses on the local network (where other PCs can connect).
fn local_ipv4_addresses() -> Vec<String> {
    let mut ips: Vec<String> = local_ip_address::list_afinet_netifas()
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, ip)| ip.is_ipv4() && !ip.is_loopback())
        .map(|(_, ip)| ip.to_string())
        .collect();
    ips.sort();
    ips.dedup();
    ips
}

#[tauri::command]
async fn start_host(relay: String, app: AppHandle, state: State<'_, AppState>) -> Result<HostInfo, String> {
    if !state.host.lock().unwrap().is_empty() {
        return Err("Paylaşım zaten açık".into());
    }
    let port = protocol::DEFAULT_PORT;
    let listener = host::bind(port)
        .await
        .map_err(|e| format!("{port} portu açılamadı: {e}"))?;
    // A fresh one-time 6-digit password and a fresh TLS certificate for every session.
    let password = format!("{:06}", rand::random_range(0..1_000_000u32));
    let (tls, fingerprint) = secure::host_tls()?;
    let config = host::HostConfig { password: password.clone(), tls, fingerprint };

    // LAN and relay connections share one queue, so only one Viewer is served at a time.
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let mut tasks = vec![
        tauri::async_runtime::spawn(host::accept_lan(listener, tx.clone())),
        tauri::async_runtime::spawn(host::serve(rx, config, app.clone())),
    ];

    let relay = relay.trim().to_string();
    let id = if relay.is_empty() {
        None
    } else {
        let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        let identity = identity::load_or_create(&dir);
        let id = identity::format_id(identity.id);
        tasks.push(tauri::async_runtime::spawn(relay::host_link(relay, identity, tx, app)));
        Some(id)
    };
    *state.host.lock().unwrap() = tasks;

    Ok(HostInfo { addresses: local_ipv4_addresses(), port, password, id })
}

#[tauri::command]
fn stop_host(state: State<'_, AppState>) {
    for task in state.host.lock().unwrap().drain(..) {
        task.abort();
    }
}

#[tauri::command]
async fn connect(
    address: String,
    password: String,
    relay: String,
    on_frame: Channel<InvokeResponseBody>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    disconnect(state.clone());
    let conn = viewer::connect(&address, &password, &relay, on_frame, app).await?;
    *state.viewer.lock().unwrap() = Some(conn);
    Ok(())
}

#[tauri::command]
fn disconnect(state: State<'_, AppState>) {
    if let Some(conn) = state.viewer.lock().unwrap().take() {
        conn.task.abort();
    }
}

#[tauri::command]
fn send_input(event: protocol::InputEvent, state: State<'_, AppState>) -> Result<(), String> {
    match state.viewer.lock().unwrap().as_ref() {
        Some(conn) => conn.input_tx.send(event).map_err(|_| "Bağlantı yok".to_string()),
        None => Err("Bağlantı yok".into()),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![start_host, stop_host, connect, disconnect, send_input])
        .run(tauri::generate_context!())
        .expect("error while starting Nexdesk");
}
