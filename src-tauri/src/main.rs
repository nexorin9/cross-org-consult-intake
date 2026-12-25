// 跨机构（远程）会诊受理系统 —— 桌面壳（Tauri v2）。
//
// 纪律（src-tauri/README.md）：
// - **核心库与 GUI 解耦**：命令层只调用 `consult_core`，**不含业务判定**；
//   判定与归并一律在核心库（src/core、src/judge、src/normalize）。
// - **托盘常驻**：托盘图标常驻，菜单含「打开受理台 / 立即拉取 / 退出」；
//   气泡显示待受理数，数字取自本地影子状态（随影子状态刷新）。
// - `cargo test`（核心库）不依赖本 crate：无图形环境可完整跑通。

use consult_core::core::model::IntakeForm;
use consult_core::core::state::RequestState;
use consult_core::platform::client::{RegionalConsultClient, RegionalConsultConfig};
use consult_core::platform::writeback::{WritebackClient, WritebackPayload};
use consult_core::store::db::Store;
use serde::Serialize;
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Emitter, Manager,
};

/// 待受理列表项（命令层输出；只透传核心库数据，不含判定）。
#[derive(Serialize)]
struct PendingItem {
    request_id: String,
    source_org: String,
    received_at: String,
    state: String,
}

/// 打开状态库（影子状态；CONSULT_STATE_DB 或默认 data/consult.db）。
fn open_store() -> Result<Store, String> {
    Store::from_env().map_err(|e| e.to_string())
}

/// 命令：拉取待受理（调用核心库平台客户端；命令层不含业务判定）。
#[tauri::command]
async fn fetch_pending() -> Result<Vec<PendingItem>, String> {
    let client = RegionalConsultClient::from_env().map_err(|e| e.to_string())?;
    let list = client.list_pending().await.map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .map(|s| PendingItem {
            request_id: s.request_id,
            source_org: s.source_org.unwrap_or_default(),
            received_at: s.received_at.unwrap_or_default(),
            state: RequestState::Pending.as_zh().to_string(),
        })
        .collect())
}

/// 命令：打开单件（区域平台详情 → 受理单；只透传核心库映射）。
#[tauri::command]
async fn open_request(request_id: String) -> Result<IntakeForm, String> {
    let client = RegionalConsultClient::from_env().map_err(|e| e.to_string())?;
    let detail = client.get_request(&request_id).await.map_err(|e| e.to_string())?;
    Ok(detail.to_intake_form())
}

/// 命令：触发写回（调用核心库写回客户端；确认闸门与幂等在核心库内）。
#[tauri::command]
async fn trigger_writeback(
    request_id: String,
    seq: u64,
    payload: WritebackPayload,
    degraded: bool,
    mapping_confirmed: bool,
) -> Result<String, String> {
    let store = open_store()?;
    let client = WritebackClient::from_env().map_err(|e| e.to_string())?;
    let outcome = client
        .submit_decision(
            &request_id,
            seq,
            &payload,
            1,
            "desktop",
            degraded,
            mapping_confirmed,
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(format!("{outcome:?}"))
}

/// 托盘气泡待受理数（取自本地影子状态：state=pending 的单据数）。
fn pending_count(store: &Store) -> usize {
    // 影子状态中待受理计数（核心库 Store；命令层只读取，不含判定）
    store
        .count_state(RequestState::Pending)
        .unwrap_or(0) as usize
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            fetch_pending,
            open_request,
            trigger_writeback
        ])
        .setup(|app| {
            // 托盘菜单：打开受理台 / 立即拉取 / 退出
            let open = MenuItem::with_id(app, "open", "打开受理台", true, None::<&str>)?;
            let pull = MenuItem::with_id(app, "pull", "立即拉取", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &pull, &quit])?;

            // 托盘气泡：待受理数（取自本地影子状态，随影子状态刷新）
            let count = open_store().map(|s| pending_count(&s)).unwrap_or(0);
            let tray = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip(format!("待受理 {count} 件"))
                .icon(app.default_window_icon().cloned().unwrap_or_default())
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "pull" => {
                        // 立即拉取：按影子状态刷新托盘气泡待受理数
                        if let Some(new_count) = open_store().ok().map(|s| pending_count(&s)) {
                            if let Ok(tray) = app.state::<tauri::tray::TrayIcon>().try_lock() {
                                let _ = tray.set_tooltip(format!("待受理 {new_count} 件"));
                            }
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            // 托盘句柄入应用状态（菜单事件里刷新气泡用）
            app.manage(tray);

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("启动 Tauri 应用失败");
}