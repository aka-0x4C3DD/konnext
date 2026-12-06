use crate::{KonnextTvWindow, TvStrings};
use slint::ComponentHandle;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TvLocale {
    #[default]
    En,
    De,
    Es,
    PtBr,
    Ru,
    Tr,
    ZhCn,
}

impl TvLocale {
    pub const ALL: [Self; 7] = [
        Self::En,
        Self::De,
        Self::Es,
        Self::PtBr,
        Self::Ru,
        Self::Tr,
        Self::ZhCn,
    ];

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::De => "de",
            Self::Es => "es",
            Self::PtBr => "pt-BR",
            Self::Ru => "ru",
            Self::Tr => "tr",
            Self::ZhCn => "zh-CN",
        }
    }

    #[must_use]
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::De => "Deutsch",
            Self::Es => "Español",
            Self::PtBr => "Português (Brasil)",
            Self::Ru => "Русский",
            Self::Tr => "Türkçe",
            Self::ZhCn => "简体中文",
        }
    }

    #[must_use]
    pub const fn index(self) -> i32 {
        match self {
            Self::En => 0,
            Self::De => 1,
            Self::Es => 2,
            Self::PtBr => 3,
            Self::Ru => 4,
            Self::Tr => 5,
            Self::ZhCn => 6,
        }
    }

    #[must_use]
    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::De,
            2 => Self::Es,
            3 => Self::PtBr,
            4 => Self::Ru,
            5 => Self::Tr,
            6 => Self::ZhCn,
            _ => Self::En,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TvTextKey {
    NavScreenViewer,
    NavFileShelf,
    NavRemoteCursor,
    NavPairing,
    NavSettings,
    DpadHint,
    StreamPlayLabel,
    StreamPauseLabel,
    StreamFullscreenLabel,
    StreamQualityLabel,
    FileShelfTitle,
    FileAcceptLabel,
    FileEmptyHint,
    CursorTitle,
    CursorClickLabel,
    CursorSpeedLabel,
    PairingTitle,
    SasLabel,
    ConfirmPairLabel,
    NewCodeLabel,
    SettingsTitle,
    LanguageLabel,
    OverscanLabel,
    DiagnosticsTitle,
    DiagnosticsConsentLabel,
    ExportDiagLabel,
    ReportBugLabel,
    SendFeedbackLabel,
    ConsentRequiredHint,
    IssueQrCaption,
    ExportedBundleLabel,
    IssueUrlReadyLabel,
}

impl TvTextKey {
    pub const ALL: &'static [Self] = &[
        Self::NavScreenViewer,
        Self::NavFileShelf,
        Self::NavRemoteCursor,
        Self::NavPairing,
        Self::NavSettings,
        Self::DpadHint,
        Self::StreamPlayLabel,
        Self::StreamPauseLabel,
        Self::StreamFullscreenLabel,
        Self::StreamQualityLabel,
        Self::FileShelfTitle,
        Self::FileAcceptLabel,
        Self::FileEmptyHint,
        Self::CursorTitle,
        Self::CursorClickLabel,
        Self::CursorSpeedLabel,
        Self::PairingTitle,
        Self::SasLabel,
        Self::ConfirmPairLabel,
        Self::NewCodeLabel,
        Self::SettingsTitle,
        Self::LanguageLabel,
        Self::OverscanLabel,
        Self::DiagnosticsTitle,
        Self::DiagnosticsConsentLabel,
        Self::ExportDiagLabel,
        Self::ReportBugLabel,
        Self::SendFeedbackLabel,
        Self::ConsentRequiredHint,
        Self::IssueQrCaption,
        Self::ExportedBundleLabel,
        Self::IssueUrlReadyLabel,
    ];
}

#[allow(clippy::too_many_arguments)]
const fn pick(
    locale: TvLocale,
    en: &'static str,
    de: &'static str,
    es: &'static str,
    pt_br: &'static str,
    ru: &'static str,
    tr: &'static str,
    zh_cn: &'static str,
) -> &'static str {
    match locale {
        TvLocale::En => en,
        TvLocale::De => de,
        TvLocale::Es => es,
        TvLocale::PtBr => pt_br,
        TvLocale::Ru => ru,
        TvLocale::Tr => tr,
        TvLocale::ZhCn => zh_cn,
    }
}

#[must_use]
pub const fn t(locale: TvLocale, key: TvTextKey) -> &'static str {
    match key {
        TvTextKey::NavScreenViewer
        | TvTextKey::NavFileShelf
        | TvTextKey::NavRemoteCursor
        | TvTextKey::NavPairing
        | TvTextKey::NavSettings
        | TvTextKey::DpadHint => t_nav(locale, key),
        TvTextKey::StreamPlayLabel
        | TvTextKey::StreamPauseLabel
        | TvTextKey::StreamFullscreenLabel
        | TvTextKey::StreamQualityLabel
        | TvTextKey::FileShelfTitle
        | TvTextKey::FileAcceptLabel
        | TvTextKey::FileEmptyHint => t_stream_files(locale, key),
        TvTextKey::CursorTitle
        | TvTextKey::CursorClickLabel
        | TvTextKey::CursorSpeedLabel
        | TvTextKey::PairingTitle
        | TvTextKey::SasLabel
        | TvTextKey::ConfirmPairLabel
        | TvTextKey::NewCodeLabel => t_cursor_pairing(locale, key),
        TvTextKey::SettingsTitle | TvTextKey::LanguageLabel | TvTextKey::OverscanLabel => {
            t_settings(locale, key)
        }
        TvTextKey::DiagnosticsTitle
        | TvTextKey::DiagnosticsConsentLabel
        | TvTextKey::ExportDiagLabel
        | TvTextKey::ReportBugLabel
        | TvTextKey::SendFeedbackLabel
        | TvTextKey::ConsentRequiredHint
        | TvTextKey::IssueQrCaption
        | TvTextKey::ExportedBundleLabel
        | TvTextKey::IssueUrlReadyLabel => t_diagnostics(locale, key),
    }
}

const fn t_nav(locale: TvLocale, key: TvTextKey) -> &'static str {
    match key {
        TvTextKey::NavScreenViewer => pick(
            locale,
            "Screen Viewer",
            "Bildschirm-Viewer",
            "Visor de Pantalla",
            "Visualizador de Tela",
            "Просмотр экрана",
            "Ekran İzleyici",
            "屏幕投屏",
        ),
        TvTextKey::NavFileShelf => pick(
            locale,
            "File Shelf",
            "Dateiablage",
            "Bandeja de Archivos",
            "Bandeja de Arquivos",
            "Полка файлов",
            "Dosya Rafı",
            "文件接收架",
        ),
        TvTextKey::NavRemoteCursor => pick(
            locale,
            "Remote Cursor",
            "Fern-Mauszeiger",
            "Cursor Remoto",
            "Cursor Remoto",
            "Удалённый курсор",
            "Uzak İmleç",
            "遥控光标板",
        ),
        TvTextKey::NavPairing => pick(
            locale,
            "Pairing",
            "Kopplung",
            "Emparejamiento",
            "Pareamento",
            "Сопряжение",
            "Eşleştirme",
            "配对码与二维码",
        ),
        TvTextKey::NavSettings => pick(
            locale,
            "Settings",
            "Einstellungen",
            "Ajustes",
            "Ajustes",
            "Настройки",
            "Ayarlar",
            "设置",
        ),
        _ => pick(
            locale,
            "D-Pad: Up/Down navigate • Right/OK enter • Back/Esc return to rail",
            "Steuerkreuz: Hoch/Runter wählen • Rechts/OK öffnen • Zurück zur Leiste",
            "Cruceta: Arriba/Abajo navega • Derecha/OK entra • Atrás/Esc vuelve",
            "Direcional: Cima/Baixo navega • Direita/OK entra • Voltar/Esc retorna",
            "Крестовина: Вверх/Вниз выбор • Вправо/OK вход • Назад возврат",
            "Yön Tuşları: Yukarı/Aşağı gez • Sağ/Tamam seç • Geri/Esc menüye dön",
            "遥控器：上下切换 • 右/确认进入 • 返回/Esc 回到导航栏",
        ),
    }
}

const fn t_stream_files(locale: TvLocale, key: TvTextKey) -> &'static str {
    match key {
        TvTextKey::StreamPlayLabel => pick(
            locale,
            "Resume Stream",
            "Stream fortsetzen",
            "Reanudar transmisión",
            "Retomar transmissão",
            "Возобновить поток",
            "Akışı Sürdür",
            "继续投屏",
        ),
        TvTextKey::StreamPauseLabel => pick(
            locale,
            "Pause Stream",
            "Stream pausieren",
            "Pausar transmisión",
            "Pausar transmissão",
            "Пауза потока",
            "Akışı Duraklat",
            "暂停投屏",
        ),
        TvTextKey::StreamFullscreenLabel => pick(
            locale,
            "Toggle Fullscreen",
            "Vollbild umschalten",
            "Alternar pantalla completa",
            "Alternar tela cheia",
            "Полный экран",
            "Tam Ekran",
            "切换全屏",
        ),
        TvTextKey::StreamQualityLabel => pick(
            locale,
            "Cycle Codec Quality",
            "Qualität wechseln",
            "Cambiar calidad",
            "Alternar qualidade",
            "Качество кодека",
            "Kodek Kalitesi",
            "切换画质模式",
        ),
        TvTextKey::FileShelfTitle => pick(
            locale,
            "TV File Shelf Receiver",
            "TV-Dateiablage-Empfänger",
            "Receptor de Archivos TV",
            "Receptor de Arquivos TV",
            "Приёмник файлов ТВ",
            "TV Dosya Alıcısı",
            "TV 文件接收架",
        ),
        TvTextKey::FileAcceptLabel => pick(
            locale,
            "Accept & Verify BLAKE3",
            "Annehmen & BLAKE3 prüfen",
            "Aceptar y verificar BLAKE3",
            "Aceitar e verificar BLAKE3",
            "Принять и проверить BLAKE3",
            "Kabul Et ve BLAKE3 Doğrula",
            "接收并校验 BLAKE3",
        ),
        _ => pick(
            locale,
            "No incoming files yet. Share files from your phone or desk to TV.",
            "Noch keine Dateien empfangen. Vom Smartphone oder PC an den TV senden.",
            "Sin archivos recibidos. Envía archivos desde tu teléfono o PC al TV.",
            "Nenhum arquivo recebido. Envie arquivos do celular ou PC para a TV.",
            "Входящих файлов пока нет. Отправьте файл с телефона или ПК на ТВ.",
            "Henüz gelen dosya yok. Telefonunuzdan veya bilgisayarınızdan TV'ye gönderin.",
            "暂无接收文件，可从手机或电脑向电视发送。",
        ),
    }
}

const fn t_cursor_pairing(locale: TvLocale, key: TvTextKey) -> &'static str {
    match key {
        TvTextKey::CursorTitle => pick(
            locale,
            "10-Foot Remote Cursor Pad",
            "10-Fuß-Fernsteuerungs-Pad",
            "Panel de Cursor Remoto",
            "Painel de Cursor Remoto",
            "Удалённая панель курсора",
            "TV Uzak İmleç Alanı",
            "大屏遥控光标板",
        ),
        TvTextKey::CursorClickLabel => pick(
            locale,
            "Send Click (OK)",
            "Klick senden (OK)",
            "Enviar clic (OK)",
            "Enviar clique (OK)",
            "Клик (OK)",
            "Tıkla (Tamam)",
            "发送点击 (确认)",
        ),
        TvTextKey::CursorSpeedLabel => pick(
            locale,
            "Cursor Speed",
            "Zeigergeschwindigkeit",
            "Velocidad del cursor",
            "Velocidade do cursor",
            "Скорость курсора",
            "İmleç Hızı",
            "光标移动速度",
        ),
        TvTextKey::PairingTitle => pick(
            locale,
            "TV Pairing (QR + 6-Digit SAS)",
            "TV-Kopplung (QR + 6-stelliger SAS)",
            "Emparejamiento TV (QR + SAS de 6 dígitos)",
            "Pareamento TV (QR + SAS de 6 dígitos)",
            "Сопряжение ТВ (QR + 6-значный SAS)",
            "TV Eşleştirme (QR + 6 Haneli SAS)",
            "电视配对（二维码 + 6 位 SAS 码）",
        ),
        TvTextKey::SasLabel => pick(
            locale,
            "6-Digit SAS Verification Code",
            "6-stelliger SAS-Prüfcode",
            "Código de verificación SAS de 6 dígitos",
            "Código de verificação SAS de 6 dígitos",
            "6-значный проверочный код SAS",
            "6 Haneli SAS Doğrulama Kodu",
            "6 位 SAS 验证码",
        ),
        TvTextKey::ConfirmPairLabel => pick(
            locale,
            "Confirm Pairing",
            "Kopplung bestätigen",
            "Confirmar emparejamiento",
            "Confirmar pareamento",
            "Подтвердить пару",
            "Eşleştirmeyi Onayla",
            "确认配对",
        ),
        _ => pick(
            locale,
            "Generate New Code",
            "Neuen Code erzeugen",
            "Generar nuevo código",
            "Gerar novo código",
            "Новый код",
            "Yeni Kod Oluştur",
            "重新生成配对码",
        ),
    }
}

const fn t_settings(locale: TvLocale, key: TvTextKey) -> &'static str {
    match key {
        TvTextKey::SettingsTitle => pick(
            locale,
            "TV Settings & Localization",
            "TV-Einstellungen & Sprache",
            "Ajustes TV e Idioma",
            "Ajustes da TV e Idioma",
            "Настройки ТВ и язык",
            "TV Ayarları ve Dil",
            "电视设置与多语言",
        ),
        TvTextKey::LanguageLabel => pick(
            locale,
            "Interface Language (7 Languages)",
            "Oberflächensprache (7 Sprachen)",
            "Idioma de interfaz (7 idiomas)",
            "Idioma da interface (7 idiomas)",
            "Язык интерфейса (7 языков)",
            "Arayüz Dili (7 Dil)",
            "界面语言（支持 7 种语言）",
        ),
        _ => pick(
            locale,
            "TV Overscan Safe Margin (48px)",
            "TV-Overscan-Sicherheitsrand (48px)",
            "Margen seguro TV (48px)",
            "Margem segura de TV (48px)",
            "Безопасный отступ ТВ (48px)",
            "TV Güvenli Kenar Boşluğu (48px)",
            "电视过扫描安全边距 (48px)",
        ),
    }
}

const fn t_diagnostics(locale: TvLocale, key: TvTextKey) -> &'static str {
    match key {
        TvTextKey::DiagnosticsTitle => pick(
            locale,
            "Redacted Diagnostics & Issue Reporting",
            "Geschwärzte Diagnose & Fehlermeldung",
            "Diagnóstico redactado e incidencias",
            "Diagnóstico mascarado e problemas",
            "Очищенная диагностика и отчёты",
            "Maskelenmiş Tanılama ve Sorun Bildirimi",
            "脱敏诊断与问题反馈",
        ),
        TvTextKey::DiagnosticsConsentLabel => pick(
            locale,
            "Include verbose diagnostics & export consent",
            "Zustimmung für Diagnose-Export erteilen",
            "Consentir exportación de diagnóstico",
            "Consentir exportação de diagnóstico",
            "Разрешить экспорт диагностики",
            "Tanılama paketi dışa aktarım onayı",
            "允许导出脱敏详细诊断包",
        ),
        TvTextKey::ExportDiagLabel => pick(
            locale,
            "Export Redacted Bundle",
            "Geschwärztes Paket exportieren",
            "Exportar paquete redactado",
            "Exportar pacote mascarado",
            "Экспорт очищенного пакета",
            "Maskelenmiş Paketi Dışa Aktar",
            "导出脱敏诊断包",
        ),
        TvTextKey::ReportBugLabel => pick(
            locale,
            "Report Bug",
            "Fehler melden",
            "Reportar error",
            "Relatar bug",
            "Сообщить о сбое",
            "Hata Bildir",
            "报告故障",
        ),
        TvTextKey::SendFeedbackLabel => pick(
            locale,
            "Send Feedback",
            "Feedback senden",
            "Enviar sugerencia",
            "Enviar feedback",
            "Отправить отзыв",
            "Geri Bildirim Gönder",
            "发送反馈",
        ),
        TvTextKey::ConsentRequiredHint => pick(
            locale,
            "Consent required before exporting diagnostic bundle.",
            "Vor dem Export ist eine ausdrückliche Zustimmung erforderlich.",
            "Se requiere consentimiento antes de exportar el diagnóstico.",
            "É necessário consentimento antes de exportar o diagnóstico.",
            "Перед экспортом требуется подтвердить согласие.",
            "Dışa aktarmadan önce onay gereklidir.",
            "导出诊断包前必须先启用同意开关。",
        ),
        TvTextKey::IssueQrCaption => pick(
            locale,
            "Scan QR on phone or open pre-filled issue URL",
            "QR mit Handy scannen oder Issue-URL öffnen",
            "Escanea el QR o abre la URL prellenada",
            "Escaneie o QR ou abra o link no navegador",
            "Сканируйте QR или откройте ссылку",
            "Telefonla QR tarayın veya URL açın",
            "手机扫码或打开预填问题链接",
        ),
        TvTextKey::ExportedBundleLabel => pick(
            locale,
            "Exported bundle",
            "Exportiertes Paket",
            "Paquete exportado",
            "Pacote exportado",
            "Экспортировано",
            "Dışa aktarılan paket",
            "已导出路径",
        ),
        _ => pick(
            locale,
            "Pre-filled GitHub issue URL ready",
            "Vorausgefüllte GitHub-URL bereit",
            "URL de incidencia lista",
            "URL de problema pronta",
            "Ссылка GitHub готова",
            "GitHub sorun URL'si hazır",
            "预填 GitHub 链接已就绪",
        ),
    }
}

pub fn apply_tv_strings_to_window(window: &KonnextTvWindow, locale: TvLocale) {
    let s = window.global::<TvStrings>();
    s.set_nav_screen_viewer(t(locale, TvTextKey::NavScreenViewer).into());
    s.set_nav_file_shelf(t(locale, TvTextKey::NavFileShelf).into());
    s.set_nav_remote_cursor(t(locale, TvTextKey::NavRemoteCursor).into());
    s.set_nav_pairing(t(locale, TvTextKey::NavPairing).into());
    s.set_nav_settings(t(locale, TvTextKey::NavSettings).into());
    s.set_dpad_hint(t(locale, TvTextKey::DpadHint).into());
    s.set_stream_play_label(t(locale, TvTextKey::StreamPlayLabel).into());
    s.set_stream_pause_label(t(locale, TvTextKey::StreamPauseLabel).into());
    s.set_stream_fullscreen_label(t(locale, TvTextKey::StreamFullscreenLabel).into());
    s.set_stream_quality_label(t(locale, TvTextKey::StreamQualityLabel).into());
    s.set_file_shelf_title(t(locale, TvTextKey::FileShelfTitle).into());
    s.set_file_accept_label(t(locale, TvTextKey::FileAcceptLabel).into());
    s.set_file_empty_hint(t(locale, TvTextKey::FileEmptyHint).into());
    s.set_cursor_title(t(locale, TvTextKey::CursorTitle).into());
    s.set_cursor_click_label(t(locale, TvTextKey::CursorClickLabel).into());
    s.set_cursor_speed_label(t(locale, TvTextKey::CursorSpeedLabel).into());
    s.set_pairing_title(t(locale, TvTextKey::PairingTitle).into());
    s.set_sas_label(t(locale, TvTextKey::SasLabel).into());
    s.set_confirm_pair_label(t(locale, TvTextKey::ConfirmPairLabel).into());
    s.set_new_code_label(t(locale, TvTextKey::NewCodeLabel).into());
    s.set_settings_title(t(locale, TvTextKey::SettingsTitle).into());
    s.set_language_label(t(locale, TvTextKey::LanguageLabel).into());
    s.set_overscan_label(t(locale, TvTextKey::OverscanLabel).into());
    s.set_diagnostics_title(t(locale, TvTextKey::DiagnosticsTitle).into());
    s.set_diagnostics_consent_label(t(locale, TvTextKey::DiagnosticsConsentLabel).into());
    s.set_export_diag_label(t(locale, TvTextKey::ExportDiagLabel).into());
    s.set_report_bug_label(t(locale, TvTextKey::ReportBugLabel).into());
    s.set_send_feedback_label(t(locale, TvTextKey::SendFeedbackLabel).into());
    s.set_consent_required_hint(t(locale, TvTextKey::ConsentRequiredHint).into());
    s.set_issue_qr_caption(t(locale, TvTextKey::IssueQrCaption).into());
    s.set_exported_bundle_label(t(locale, TvTextKey::ExportedBundleLabel).into());
    s.set_issue_url_ready_label(t(locale, TvTextKey::IssueUrlReadyLabel).into());
}
