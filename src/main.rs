#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_icon;
mod config;
mod display;
mod engine;
mod gpu;
mod hotkey;
mod i18n;
mod icons;
mod monitor;
mod osd;
mod tray;
mod ui;

use std::sync::Arc;

use gpui::{
    App, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;

use crate::config::AppConfig;
use crate::engine::{AppCommand, PrismEngine};
use crate::icons::PrismAssets;
use crate::monitor::SystemMonitor;
use crate::osd::OsdService;
use crate::tray::TrayService;
use crate::ui::app_view::PrismAppView;

const WINDOW_WIDTH: f32 = 830.0;
const WINDOW_HEIGHT: f32 = 595.0;

fn open_main_window(cx: &mut App, engine: Arc<PrismEngine>) {
    // If a window is already open, just activate & focus it
    if let Some(existing) = cx.windows().first().copied() {
        let _ = existing.update(cx, |_, window, _| {
            window.activate_window();
        });
        cx.activate(true);
        return;
    }

    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: None,
            is_resizable: false,
            is_minimizable: true,
            titlebar: Some(TitlebarOptions {
                title: Some("PrismSettings".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            focus: true,
            ..Default::default()
        },
        move |window, cx| {
            window.on_next_frame(|_, _| {
                app_icon::apply_app_icon_to_main_window();
            });
            cx.new(|cx| PrismAppView::new(Arc::clone(&engine), window, cx))
        },
    )
    .detach_and_log_err(cx);
    cx.activate(true);
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // If PrismSettings is already running (e.g. minimized in the system tray), focus/reopen its window.
    if tray::activate_existing_instance() {
        return;
    }

    let cfg = AppConfig::load();
    let start_minimized = cfg.start_minimized;

    // Start core background services
    let osd = OsdService::start();
    let engine = PrismEngine::new(cfg, Arc::clone(&osd));
    let monitor = SystemMonitor::start(Arc::clone(&engine));
    let tray = TrayService::start(Arc::clone(&engine));

    // Guarantee desktop colors are always restored even on unexpected panic
    let panic_engine = Arc::clone(&engine);
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        panic_engine.shutdown_and_restore();
        prev_hook(info);
    }));

    let app_engine = Arc::clone(&engine);
    let close_engine = Arc::clone(&engine);
    let close_monitor = Arc::clone(&monitor);
    let close_tray = Arc::clone(&tray);
    let close_osd = Arc::clone(&osd);

    let bg_monitor = Arc::clone(&monitor);
    let bg_tray = Arc::clone(&tray);
    let bg_osd = Arc::clone(&osd);

    application()
        .with_assets(PrismAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
        // Handle window close: either stay alive in tray (0 GPU cost!) or exit cleanly
        cx.on_window_closed(move |cx, _window_id| {
            // Turn off Live Preview if window closed
            close_engine.set_live_preview(None);
            if !close_engine.config().minimize_to_tray_on_close && cx.windows().is_empty() {
                close_monitor.shutdown();
                close_tray.shutdown();
                close_osd.shutdown();
                close_engine.shutdown_and_restore();
                cx.quit();
            }
        })
        .detach();

        // Listen for Tray "Show Window" and "Exit" commands even when 0 windows are open
        let rx = app_engine.app_command_receiver();
        let eng_for_bg = Arc::clone(&app_engine);
        cx.spawn(async move |cx| {
            while let Ok(cmd) = rx.recv().await {
                match cmd {
                    AppCommand::ShowWindow => {
                        let eng = Arc::clone(&eng_for_bg);
                        let _ = cx.update(move |cx| {
                            open_main_window(cx, eng);
                        });
                    }
                    AppCommand::ExitRequested => {
                        bg_monitor.shutdown();
                        bg_tray.shutdown();
                        bg_osd.shutdown();
                        eng_for_bg.shutdown_and_restore();
                        let _ = cx.update(|cx| cx.quit());
                        break;
                    }
                }
            }
        })
        .detach();

        if !start_minimized {
            open_main_window(cx, Arc::clone(&app_engine));
        }
    });

    // Final safety cleanup on normal exit
    monitor.shutdown();
    tray.shutdown();
    osd.shutdown();
    engine.shutdown_and_restore();
}
