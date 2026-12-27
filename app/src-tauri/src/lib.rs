//! Charon Companion — Tauri v2 mobile & desktop app backed by `badge-core` and `badge-proto`.

mod ble;
mod commands;
mod schedule;

use commands::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default().manage(AppState::default());

    match tauri_plugin_blec::try_init() {
        Ok(plugin) => builder = builder.plugin(plugin),
        Err(e) => eprintln!("Failed to initialize BLE plugin: {e:?}"),
    }

    builder
        .invoke_handler(tauri::generate_handler![
            commands::ble_status,
            commands::ble_scan,
            commands::ble_stop_scan,
            commands::ble_connect,
            commands::ble_disconnect,
            commands::list_zones,
            commands::get_badge_info,
            commands::sync_time,
            commands::get_settings,
            commands::save_settings,
            commands::set_wifi,
            commands::set_source_url,
            commands::preview_vcard,
            commands::parse_raw_vcard,
            commands::get_own_card,
            commands::set_own_card,
            commands::get_qr_slots,
            commands::set_qr_slot,
            commands::list_received_cards,
            commands::delete_received_card,
            commands::add_received_card,
            commands::upload_schedule_from_url,
            commands::upload_schedule_from_text,
            commands::load_badge_schedule,
            commands::set_talk_star,
            commands::sync_my_schedule,
            commands::list_alarms,
            commands::add_alarm,
            commands::edit_alarm,
            commands::set_alarm_enabled,
            commands::delete_alarm,
            commands::clear_alarms,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Charon companion app");
}
