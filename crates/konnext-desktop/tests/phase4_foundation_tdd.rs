use konnext_core::engine::{EngineCommand, KonnextEngine};
use konnext_core::i18n::{LanguagePreference, Locale};
use konnext_core::modules::ToggleableModule;
use konnext_core::store::CoreStore;
use konnext_desktop::app::{update_app, view_root};
use konnext_desktop::app_phase4::Phase4Msg;
use konnext_desktop::state::{KonnextApp, Message, Page, PageScope};
use konnext_desktop::views::search::matching_entries;
use konnext_platform::theme::{ColorMode, DesktopStyle, DetectedTheme};
use konnext_proto::phase4::{DaemonMode, DeckPreset};
use tempfile::TempDir;

async fn spawn_phase4_app(dir: &TempDir) -> (konnext_core::engine::EngineHandle, KonnextApp) {
    let (engine, ev_rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let app = KonnextApp::from_bootstrap(
        engine.clone(),
        ev_rx,
        None,
        None,
        false,
        DetectedTheme {
            style: DesktopStyle::GnomeAdwaita,
            mode: ColorMode::Dark,
            accent: None,
        },
        snap,
    );
    (engine, app)
}

#[tokio::test(flavor = "multi_thread")]
async fn phase4_pages_render_and_match_search_across_all_seven_locales() {
    assert_eq!(Page::ALL.len(), 33);
    assert_eq!(ToggleableModule::ALL.len(), 29);

    let dir = TempDir::new().expect("temp dir");
    let (engine, mut app) = spawn_phase4_app(&dir).await;

    let phase4_pages = [
        Page::MultiDevice,
        Page::Deck,
        Page::ReZume,
        Page::LoginAdmin,
        Page::PhoneUnlock,
        Page::AirPlaySmb,
        Page::KonnextIphone,
    ];
    for page in phase4_pages {
        assert!(app.is_page_enabled(page));
        let expected_scope = if page == Page::MultiDevice {
            PageScope::Global
        } else {
            PageScope::Computer
        };
        assert_eq!(page.scope(), expected_scope);
        for locale in Locale::ALL {
            app.config.language = match locale {
                Locale::En => LanguagePreference::En,
                Locale::De => LanguagePreference::De,
                Locale::Es => LanguagePreference::Es,
                Locale::PtBr => LanguagePreference::PtBr,
                Locale::Ru => LanguagePreference::Ru,
                Locale::Tr => LanguagePreference::Tr,
                Locale::ZhCn => LanguagePreference::ZhCn,
            };
            app.page = page;
            let _ = view_root(&app);
        }
    }

    app.config.language = LanguagePreference::En;
    for query in [
        "multi-device",
        "deck",
        "rezume",
        "login",
        "phone unlock",
        "airplay",
        "konnext iphone",
    ] {
        assert!(
            !matching_entries(&app, query).is_empty(),
            "Quick Search did not match `{query}`"
        );
    }

    let _ = engine.send(EngineCommand::Shutdown);
}

#[tokio::test(flavor = "multi_thread")]
async fn phase4_messages_update_and_persist_to_core_store() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, mut app) = spawn_phase4_app(&dir).await;

    for msg in [
        Phase4Msg::SetDaemonMode(DaemonMode::SystemWide),
        Phase4Msg::ToggleAcrossDevicesNotifs(true),
        Phase4Msg::ToggleProximityLock(true),
        Phase4Msg::ToggleBiometricUnlock(true),
        Phase4Msg::ToggleAirPlayReceiver(true),
        Phase4Msg::ToggleSmbShare(true),
        Phase4Msg::ToggleIpaAutoRefresh(true),
        Phase4Msg::SelectDeckPreset(DeckPreset::Dev),
    ] {
        let _ = update_app(&mut app, Message::Phase4(msg));
    }

    assert_eq!(app.config.daemon_mode, DaemonMode::SystemWide);
    assert!(app.config.across_devices_notifications);
    assert!(app.config.proximity_lock_enabled);
    assert!(app.config.biometric_unlock_enabled);
    assert!(app.config.airplay_receiver_enabled);
    assert!(app.config.smb_share_enabled);
    assert!(app.config.ipa_auto_refresh_enabled);
    assert_eq!(app.phase4.active_deck_preset, DeckPreset::Dev);

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    let store = loop {
        let loaded = CoreStore::load_or_init(dir.path()).expect("reload store");
        if loaded.config.daemon_mode == DaemonMode::SystemWide
            && loaded.config.ipa_auto_refresh_enabled
        {
            break loaded;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for Phase 4 AppConfig persistence"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    let _ = engine.send(EngineCommand::Shutdown);
    assert_eq!(store.config.daemon_mode, DaemonMode::SystemWide);
    assert!(store.config.across_devices_notifications);
    assert!(store.config.proximity_lock_enabled);
    assert!(store.config.biometric_unlock_enabled);
    assert!(store.config.airplay_receiver_enabled);
    assert!(store.config.smb_share_enabled);
    assert!(store.config.ipa_auto_refresh_enabled);
}
