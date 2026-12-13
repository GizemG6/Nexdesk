mod capture;

/// Arayüzden çağrılır: ekranın anlık görüntüsünü data URL olarak döner.
/// `async` olduğu için ana (UI) iş parçacığını bloklamaz.
#[tauri::command]
async fn capture_screen(quality: Option<u8>) -> Result<String, String> {
    capture::capture_data_url(quality.unwrap_or(70))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![capture_screen])
        .run(tauri::generate_context!())
        .expect("Nexdesk başlatılırken hata oluştu");
}
