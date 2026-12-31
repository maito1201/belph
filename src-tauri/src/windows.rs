//! ウィンドウとトレイ。担当: Agent A（data & surface）
//! main（フルサイズ: チケットボード+秘書チャット）は tauri.conf.json で定義。
//! mini（画面端に常駐する吹き出し）はここで作る: 透明・枠なし・最前面・タスクバー非表示・初期は非表示。
//! main を閉じても終了せず隠す。トレイ: 「ボードを開く」「ミニ表示」「終了」。

use anyhow::{Context, Result, anyhow, bail};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Monitor, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub const MAIN: &str = "main";
pub const MINI: &str = "mini";

/// ミニ表示の初期サイズ（論理px）
const MINI_INITIAL_SIZE: (f64, f64) = (360.0, 140.0);
/// 作業領域の端からの余白（論理px）
const MARGIN: f64 = 16.0;

/// 一度でも画面に出したか。2回目以降は利用者がドラッグで動かした位置を保つ
static MINI_PLACED: AtomicBool = AtomicBool::new(false);

const MENU_OPEN_BOARD: &str = "open_board";
const MENU_SHOW_MINI: &str = "show_mini";
const MENU_QUIT: &str = "quit";

/// mini ウィンドウとトレイを作り、main の閉じる操作を「隠す」にする
pub fn setup(app: &tauri::App) -> Result<()> {
    app.manage(TicketRequest::default());
    create_mini(app)?;
    create_tray(app)?;

    let main = app.get_webview_window(MAIN).context("ボードのウィンドウがありません")?;
    let handle = app.handle().clone();
    main.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = set_mode(&handle, "mini") {
                log::error!("ミニ表示に切り替えられません: {e:#}");
            }
        }
    });
    Ok(())
}

/// "mini" | "full"。片方を出してもう片方を隠す
pub fn set_mode(app: &AppHandle, mode: &str) -> Result<()> {
    set_mode_for_ticket(app, mode, None)
}

// フル表示の初期化中でもクリックを失わない。本文は渡さず現在のボードから引く。
#[derive(Default)]
pub(crate) struct TicketRequest(std::sync::Mutex<Option<i64>>);

impl TicketRequest {
    fn select(&self, id: Option<i64>) {
        *self.0.lock().unwrap() = id;
    }

    pub(crate) fn take(&self) -> Option<i64> {
        self.0.lock().unwrap().take()
    }
}

pub(crate) fn set_mode_for_ticket(app: &AppHandle, mode: &str, id: Option<i64>) -> Result<()> {
    match mode {
        "mini" => {
            let mini = window(app, MINI)?;
            window(app, MAIN)?.hide()?;
            if !MINI_PLACED.swap(true, Ordering::SeqCst) {
                let scale = mini.scale_factor()?;
                let size = mini.outer_size()?.to_logical::<f64>(scale);
                place_bottom_right(&mini, (size.width, size.height))?;
            }
            // set_focus は呼ばない（他アプリで作業中の人からフォーカスを奪わない）
            mini.show()?;
        }
        "full" => {
            let main = window(app, MAIN)?;
            let request = app.state::<TicketRequest>();
            request.select(id);
            if id.is_some() {
                main.emit("ticket-requested", ())?;
            }
            main.show()?;
            main.unminimize()?;
            main.set_focus()?;
            window(app, MINI)?.hide()?;
        }
        other => bail!("表示モードが不正です: {other}"),
    }
    Ok(())
}

/// mini の大きさを変える。今の窓の右下の角を動かさずに伸び縮みさせる
/// （利用者がドラッグで置いた場所を保つ。初回の配置は set_mode で作業領域の右下にする）
pub fn resize_mini(app: &AppHandle, width: f64, height: f64) -> Result<()> {
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        bail!("ミニ表示の大きさが不正です: {width}x{height}");
    }
    let mini = window(app, MINI)?;
    let scale = mini.scale_factor()?;
    let pos = mini.outer_position()?.to_logical::<f64>(scale);
    let size = mini.outer_size()?.to_logical::<f64>(scale);
    let (x, y) = keep_bottom_right((pos.x, pos.y), (size.width, size.height), (width, height));
    mini.set_size(LogicalSize::new(width, height))?;
    mini.set_position(LogicalPosition::new(x, y))?;
    Ok(())
}

/// 右下の角を固定して大きさを old_size → new_size に変えた時の左上座標
pub fn keep_bottom_right(old_pos: (f64, f64), old_size: (f64, f64), new_size: (f64, f64)) -> (f64, f64) {
    (old_pos.0 + old_size.0 - new_size.0, old_pos.1 + old_size.1 - new_size.1)
}

/// 作業領域（論理座標）の右下に size の窓を置いた時の左上座標。
/// 窓が作業領域より大きい場合は左上が作業領域からはみ出さないようにする
pub fn bottom_right(
    work_area_pos: (f64, f64),
    work_area_size: (f64, f64),
    size: (f64, f64),
    margin: f64,
) -> (f64, f64) {
    let x = work_area_pos.0 + work_area_size.0 - size.0 - margin;
    let y = work_area_pos.1 + work_area_size.1 - size.1 - margin;
    (x.max(work_area_pos.0), y.max(work_area_pos.1))
}

/// 物理座標の矩形を論理座標にする（Monitor::work_area は物理座標）
pub fn physical_rect_to_logical(pos: (i32, i32), size: (u32, u32), scale: f64) -> ((f64, f64), (f64, f64)) {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    (
        (pos.0 as f64 / scale, pos.1 as f64 / scale),
        (size.0 as f64 / scale, size.1 as f64 / scale),
    )
}

/// モニターの作業領域の右下に size の窓を置く左上座標（論理）
fn bottom_right_on(monitor: &Monitor, size: (f64, f64)) -> (f64, f64) {
    let area = monitor.work_area();
    let (pos, area_size) = physical_rect_to_logical(
        (area.position.x, area.position.y),
        (area.size.width, area.size.height),
        monitor.scale_factor(),
    );
    bottom_right(pos, area_size, size, MARGIN)
}

/// mini が今いるモニター（無ければ主モニター）の作業領域の右下に寄せる
fn place_bottom_right(mini: &WebviewWindow, size: (f64, f64)) -> Result<()> {
    let monitor = match mini.current_monitor()? {
        Some(m) => Some(m),
        None => mini.primary_monitor()?,
    };
    let Some(monitor) = monitor else {
        log::warn!("モニターが見つからないため、ミニ表示の位置を変えません");
        return Ok(());
    };
    let (x, y) = bottom_right_on(&monitor, size);
    mini.set_position(LogicalPosition::new(x, y))?;
    Ok(())
}

fn window(app: &AppHandle, label: &str) -> Result<WebviewWindow> {
    app.get_webview_window(label).ok_or_else(|| anyhow!("ウィンドウ {label} がありません"))
}

fn create_mini(app: &tauri::App) -> Result<()> {
    let (w, h) = MINI_INITIAL_SIZE;
    let builder = WebviewWindowBuilder::new(app, MINI, WebviewUrl::App("index.html".into()))
        .title("Belph")
        .inner_size(w, h)
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .accept_first_mouse(true)
        .shadow(false)
        .visible(false)
        .focused(false);
    #[cfg(target_os = "macos")]
    let builder = builder.visible_on_all_workspaces(true);
    let builder = match app.primary_monitor()? {
        Some(m) => {
            let (x, y) = bottom_right_on(&m, (w, h));
            builder.position(x, y)
        }
        None => builder,
    };
    builder.build().context("ミニ表示のウィンドウを作れません")?;
    Ok(())
}

fn create_tray(app: &tauri::App) -> Result<()> {
    let open_board = MenuItem::with_id(app, MENU_OPEN_BOARD, "ボードを開く", true, None::<&str>)?;
    let show_mini = MenuItem::with_id(app, MENU_SHOW_MINI, "ミニ表示にする", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "終了", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_board, &show_mini, &separator, &quit])?;

    let mut tray = TrayIconBuilder::with_id("belph")
        .tooltip("Belph")
        .menu(&menu)
        .on_menu_event(on_tray_menu);
    match app.default_window_icon() {
        Some(icon) => tray = tray.icon(icon.clone()),
        None => log::warn!("アプリのアイコンが無いため、トレイにアイコンを付けられません"),
    }
    tray.build(app).context("トレイを作れません")?;
    Ok(())
}

fn on_tray_menu(app: &AppHandle, event: MenuEvent) {
    let result = match event.id().as_ref() {
        MENU_OPEN_BOARD => set_mode(app, "full"),
        MENU_SHOW_MINI => set_mode(app, "mini"),
        MENU_QUIT => {
            app.exit(0);
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(e) = result {
        log::error!("トレイの操作に失敗しました: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_request_tracks_the_last_click_and_is_consumed_once() {
        let request = TicketRequest::default();
        assert_eq!(request.take(), None);
        request.select(Some(1));
        request.select(Some(2));
        assert_eq!(request.take(), Some(2));
        assert_eq!(request.take(), None);
        request.select(Some(3));
        request.select(None);
        assert_eq!(request.take(), None);
    }

    #[test]
    fn bottom_right_leaves_margin_from_work_area_edges() {
        // 1440x900 の画面で上にメニューバー（25px）がある作業領域
        let pos = bottom_right((0.0, 25.0), (1440.0, 875.0), (360.0, 140.0), 16.0);
        assert_eq!(pos, (1440.0 - 360.0 - 16.0, 25.0 + 875.0 - 140.0 - 16.0));
    }

    #[test]
    fn bottom_right_respects_work_area_origin_on_secondary_monitor() {
        // 主モニターの左側に置いたサブモニター（原点が負）
        let pos = bottom_right((-1920.0, 0.0), (1920.0, 1080.0), (300.0, 100.0), 16.0);
        assert_eq!(pos, (-300.0 - 16.0, 1080.0 - 100.0 - 16.0));
    }

    #[test]
    fn bottom_right_keeps_top_left_inside_when_window_is_too_large() {
        let pos = bottom_right((0.0, 25.0), (800.0, 600.0), (900.0, 700.0), 16.0);
        assert_eq!(pos, (0.0, 25.0));
    }

    #[test]
    fn keep_bottom_right_grows_up_and_left_from_the_same_corner() {
        assert_eq!(keep_bottom_right((1000.0, 700.0), (360.0, 140.0), (380.0, 200.0)), (980.0, 640.0));
        assert_eq!(keep_bottom_right((1000.0, 700.0), (360.0, 140.0), (300.0, 100.0)), (1060.0, 740.0));
    }

    #[test]
    fn physical_rect_is_divided_by_scale_factor() {
        // Retina（scale 2.0）では物理 2880x1750 が論理 1440x875
        let (pos, size) = physical_rect_to_logical((0, 50), (2880, 1750), 2.0);
        assert_eq!(pos, (0.0, 25.0));
        assert_eq!(size, (1440.0, 875.0));
        let placed = bottom_right(pos, size, (360.0, 140.0), 16.0);
        assert_eq!(placed, (1064.0, 744.0));
    }
}
