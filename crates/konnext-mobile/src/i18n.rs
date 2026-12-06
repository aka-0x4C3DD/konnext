use crate::model::{ConnectionStatus, MobileFlavor, MobileThemeStyle};
use crate::{KonnextMobileWindow, MobileStrings};
use slint::ComponentHandle;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MobileLocale {
    #[default]
    En,
    De,
    Es,
    PtBr,
    Ru,
    Tr,
    ZhCn,
}

impl MobileLocale {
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

    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        let clean = tag
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .replace('_', "-");
        if clean.starts_with("pt") {
            Some(Self::PtBr)
        } else if clean.starts_with("zh") {
            Some(Self::ZhCn)
        } else if clean.starts_with("de") {
            Some(Self::De)
        } else if clean.starts_with("es") {
            Some(Self::Es)
        } else if clean.starts_with("ru") {
            Some(Self::Ru)
        } else if clean.starts_with("tr") {
            Some(Self::Tr)
        } else if clean.starts_with("en") {
            Some(Self::En)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MobileTextKey {
    NavOverview,
    NavRemote,
    NavFiles,
    NavSettings,
    OverviewTitle,
    DeviceStatusTitle,
    StatusReady,
    StatusDiscovering,
    StatusConnected,
    StatusOffline,
    StatusError,
    PairingTitle,
    SasLabel,
    RefreshPairLabel,
    PhoneToPhoneLabel,
    PhoneToPhoneDesc,
    ActivePeerLabel,
    QuickActionsTitle,
    ActionClipboard,
    ActionFind,
    ActionLock,
    PhoneNetTitle,
    PhoneNetDesc,
    PhoneNetRx,
    PhoneNetTx,
    PhoneNetTunnels,
    FlavorBannerTitle,
    FlavorStandardHint,
    FlavorFullHint,
    FlavorIosHint,
    EmptyPeersHint,
    ErrorRetryHint,
    RetryLabel,
    PermissionHint,
    RemoteTitle,
    TouchpadTitle,
    TouchpadHint,
    LeftClickLabel,
    RightClickLabel,
    PinchZoomLabel,
    PinchResetLabel,
    KeyboardTitle,
    KeyInputPlaceholder,
    SendKeyLabel,
    UsbLayoutLabel,
    DpadTitle,
    GamepadModeLabel,
    GamepadQuicLabel,
    GamepadBtLabel,
    FilesTitle,
    FileShelfTitle,
    ShareSheetLabel,
    EmptyFilesHint,
    PhotoBackupTitle,
    BackupStartLabel,
    BackupPauseLabel,
    BackupSyncedLabel,
    BackupPendingLabel,
    MediaSharingTitle,
    ShareScreenLabel,
    ShareCameraLabel,
    ShareAudioLabel,
    ClipboardDropTitle,
    DropPlaceholder,
    PostDropLabel,
    SyncClipboardLabel,
    SettingsTitle,
    LanguageLabel,
    ThemeLabel,
    ThemeM3Label,
    ThemeCupertinoLabel,
    ColorModeLabel,
    ModeSystemLabel,
    ModeLightLabel,
    ModeDarkLabel,
    SecurityTitle,
    BiometricLockLabel,
    DiagnosticsTitle,
    RefreshDiagLabel,
    CopyDiagLabel,
    DiagnosticsConsentLabel,
    DiagnosticsConsentDesc,
    ExportDiagLabel,
    ReportIssueLabel,
    SendFeedbackLabel,
    ConsentRequiredHint,
    ExportedBundleLabel,
    IssueUrlReadyLabel,
}

impl MobileTextKey {
    pub const ALL: &'static [Self] = &[
        Self::NavOverview,
        Self::NavRemote,
        Self::NavFiles,
        Self::NavSettings,
        Self::OverviewTitle,
        Self::DeviceStatusTitle,
        Self::StatusReady,
        Self::StatusDiscovering,
        Self::StatusConnected,
        Self::StatusOffline,
        Self::StatusError,
        Self::PairingTitle,
        Self::SasLabel,
        Self::RefreshPairLabel,
        Self::PhoneToPhoneLabel,
        Self::PhoneToPhoneDesc,
        Self::ActivePeerLabel,
        Self::QuickActionsTitle,
        Self::ActionClipboard,
        Self::ActionFind,
        Self::ActionLock,
        Self::PhoneNetTitle,
        Self::PhoneNetDesc,
        Self::PhoneNetRx,
        Self::PhoneNetTx,
        Self::PhoneNetTunnels,
        Self::FlavorBannerTitle,
        Self::FlavorStandardHint,
        Self::FlavorFullHint,
        Self::FlavorIosHint,
        Self::EmptyPeersHint,
        Self::ErrorRetryHint,
        Self::RetryLabel,
        Self::PermissionHint,
        Self::RemoteTitle,
        Self::TouchpadTitle,
        Self::TouchpadHint,
        Self::LeftClickLabel,
        Self::RightClickLabel,
        Self::PinchZoomLabel,
        Self::PinchResetLabel,
        Self::KeyboardTitle,
        Self::KeyInputPlaceholder,
        Self::SendKeyLabel,
        Self::UsbLayoutLabel,
        Self::DpadTitle,
        Self::GamepadModeLabel,
        Self::GamepadQuicLabel,
        Self::GamepadBtLabel,
        Self::FilesTitle,
        Self::FileShelfTitle,
        Self::ShareSheetLabel,
        Self::EmptyFilesHint,
        Self::PhotoBackupTitle,
        Self::BackupStartLabel,
        Self::BackupPauseLabel,
        Self::BackupSyncedLabel,
        Self::BackupPendingLabel,
        Self::MediaSharingTitle,
        Self::ShareScreenLabel,
        Self::ShareCameraLabel,
        Self::ShareAudioLabel,
        Self::ClipboardDropTitle,
        Self::DropPlaceholder,
        Self::PostDropLabel,
        Self::SyncClipboardLabel,
        Self::SettingsTitle,
        Self::LanguageLabel,
        Self::ThemeLabel,
        Self::ThemeM3Label,
        Self::ThemeCupertinoLabel,
        Self::ColorModeLabel,
        Self::ModeSystemLabel,
        Self::ModeLightLabel,
        Self::ModeDarkLabel,
        Self::SecurityTitle,
        Self::BiometricLockLabel,
        Self::DiagnosticsTitle,
        Self::RefreshDiagLabel,
        Self::CopyDiagLabel,
        Self::DiagnosticsConsentLabel,
        Self::DiagnosticsConsentDesc,
        Self::ExportDiagLabel,
        Self::ReportIssueLabel,
        Self::SendFeedbackLabel,
        Self::ConsentRequiredHint,
        Self::ExportedBundleLabel,
        Self::IssueUrlReadyLabel,
    ];
}

#[allow(clippy::too_many_arguments)]
const fn pick(
    locale: MobileLocale,
    en: &'static str,
    de: &'static str,
    es: &'static str,
    pt_br: &'static str,
    ru: &'static str,
    tr: &'static str,
    zh_cn: &'static str,
) -> &'static str {
    match locale {
        MobileLocale::En => en,
        MobileLocale::De => de,
        MobileLocale::Es => es,
        MobileLocale::PtBr => pt_br,
        MobileLocale::Ru => ru,
        MobileLocale::Tr => tr,
        MobileLocale::ZhCn => zh_cn,
    }
}

#[must_use]
#[allow(clippy::too_many_lines)]
pub const fn t(locale: MobileLocale, key: MobileTextKey) -> &'static str {
    match key {
        MobileTextKey::NavOverview => pick(
            locale,
            "Overview",
            "Übersicht",
            "Resumen",
            "Visão geral",
            "Обзор",
            "Genel",
            "概览",
        ),
        MobileTextKey::NavRemote => pick(
            locale,
            "Remote",
            "Fernbedienung",
            "Remoto",
            "Remoto",
            "Пульт",
            "Kumanda",
            "遥控",
        ),
        MobileTextKey::NavFiles => pick(
            locale,
            "Files",
            "Dateien",
            "Archivos",
            "Arquivos",
            "Файлы",
            "Dosyalar",
            "文件",
        ),
        MobileTextKey::NavSettings => pick(
            locale,
            "Settings",
            "Einstellungen",
            "Ajustes",
            "Ajustes",
            "Настройки",
            "Ayarlar",
            "设置",
        ),
        MobileTextKey::OverviewTitle => pick(
            locale,
            "Overview & Connect",
            "Übersicht & Verbinden",
            "Resumen y Conexión",
            "Visão geral e Conexão",
            "Обзор и подключение",
            "Genel Bakış ve Bağlantı",
            "概览与连接",
        ),
        MobileTextKey::DeviceStatusTitle => pick(
            locale,
            "Device Status",
            "Gerätestatus",
            "Estado del dispositivo",
            "Status do dispositivo",
            "Статус устройства",
            "Cihaz Durumu",
            "设备状态",
        ),
        MobileTextKey::StatusReady => pick(
            locale,
            "Ready",
            "Bereit",
            "Listo",
            "Pronto",
            "Готово",
            "Hazır",
            "就绪",
        ),
        MobileTextKey::StatusDiscovering => pick(
            locale,
            "Discovering…",
            "Suche läuft…",
            "Buscando…",
            "Descobrindo…",
            "Поиск…",
            "Aranıyor…",
            "正在发现…",
        ),
        MobileTextKey::StatusConnected => pick(
            locale,
            "Connected",
            "Verbunden",
            "Conectado",
            "Conectado",
            "Подключено",
            "Bağlı",
            "已连接",
        ),
        MobileTextKey::StatusOffline => pick(
            locale,
            "Offline",
            "Getrennt",
            "Sin conexión",
            "Offline",
            "Офлайн",
            "Çevrimdışı",
            "离线",
        ),
        MobileTextKey::StatusError => pick(
            locale,
            "Error",
            "Fehler",
            "Error",
            "Erro",
            "Ошибка",
            "Hata",
            "错误",
        ),
        MobileTextKey::PairingTitle => pick(
            locale,
            "SAS & QR Pairing",
            "SAS- & QR-Kopplung",
            "Emparejamiento SAS y QR",
            "Pareamento SAS e QR",
            "Сопряжение SAS и QR",
            "SAS ve QR Eşleştirme",
            "SAS 与二维码配对",
        ),
        MobileTextKey::SasLabel => pick(
            locale,
            "6-Digit SAS Code",
            "6-stelliger SAS-Code",
            "Código SAS de 6 dígitos",
            "Código SAS de 6 dígitos",
            "6-значный код SAS",
            "6 haneli SAS kodu",
            "6 位 SAS 验证码",
        ),
        MobileTextKey::RefreshPairLabel => pick(
            locale,
            "New Code",
            "Neuer Code",
            "Nuevo código",
            "Novo código",
            "Новый код",
            "Yeni Kod",
            "刷新配对码",
        ),
        MobileTextKey::PhoneToPhoneLabel => pick(
            locale,
            "Phone-to-Phone Mode",
            "Telefon-zu-Telefon-Modus",
            "Modo teléfono a teléfono",
            "Modo telefone a telefone",
            "Режим смартфон–смартфон",
            "Telefondan Telefona Mod",
            "手机直连模式",
        ),
        MobileTextKey::PhoneToPhoneDesc => pick(
            locale,
            "Pair and transfer directly with another phone without a desktop.",
            "Direkt mit einem anderen Smartphone koppeln und teilen.",
            "Empareja y transfiere directo con otro teléfono sin PC.",
            "Pareie e transfira direto com outro celular sem PC.",
            "Прямое сопряжение и передача между двумя телефонами без ПК.",
            "Masaüstü olmadan başka bir telefonla doğrudan eşleşip aktarın.",
            "无需桌面端即可与另一台手机直接配对并互传。",
        ),
        MobileTextKey::ActivePeerLabel => pick(
            locale,
            "Active Peer",
            "Aktives Gerät",
            "Dispositivo activo",
            "Dispositivo ativo",
            "Активное устройство",
            "Etkin Cihaz",
            "当前对端设备",
        ),
        MobileTextKey::QuickActionsTitle => pick(
            locale,
            "Quick Actions",
            "Schnellaktionen",
            "Acciones rápidas",
            "Ações rápidas",
            "Быстрые действия",
            "Hızlı Eylemler",
            "快捷操作",
        ),
        MobileTextKey::ActionClipboard => pick(
            locale,
            "Clipboard Sync",
            "Zwischenablage",
            "Portapapeles",
            "Área de transf.",
            "Буфер",
            "Pano Eşitle",
            "同步剪贴板",
        ),
        MobileTextKey::ActionFind => pick(
            locale,
            "Find Device",
            "Gerät suchen",
            "Buscar equipo",
            "Buscar aparelho",
            "Найти устройство",
            "Cihazı Bul",
            "查找设备",
        ),
        MobileTextKey::ActionLock => pick(
            locale,
            "Lock Screen",
            "Sperren",
            "Bloquear",
            "Bloquear tela",
            "Заблокировать",
            "Kilitle",
            "锁定屏幕",
        ),
        MobileTextKey::PhoneNetTitle => pick(
            locale,
            "PhoneNet Tunnel",
            "PhoneNet-Tunnel",
            "Túnel PhoneNet",
            "Túnel PhoneNet",
            "Туннель PhoneNet",
            "PhoneNet Tüneli",
            "PhoneNet 隧道",
        ),
        MobileTextKey::PhoneNetDesc => pick(
            locale,
            "Share mobile internet via SOCKS5 / HTTP CONNECT without root.",
            "Mobiles Internet per SOCKS5 / HTTP CONNECT ohne Root teilen.",
            "Comparte internet móvil por SOCKS5 / HTTP CONNECT sin root.",
            "Compartilhe internet móvel via SOCKS5 / HTTP CONNECT sem root.",
            "Раздача мобильного интернета через SOCKS5 / HTTP CONNECT без root.",
            "Root olmadan SOCKS5 / HTTP CONNECT ile mobil internet paylaşın.",
            "免 Root 通过 SOCKS5 / HTTP CONNECT 共享移动网络。",
        ),
        MobileTextKey::PhoneNetRx => pick(locale, "RX", "RX", "RX", "RX", "Вх.", "Alınan", "接收"),
        MobileTextKey::PhoneNetTx => {
            pick(locale, "TX", "TX", "TX", "TX", "Исх.", "Gönderilen", "发送")
        }
        MobileTextKey::PhoneNetTunnels => pick(
            locale,
            "Tunnels",
            "Tunnel",
            "Túneles",
            "Túneis",
            "Туннели",
            "Tüneller",
            "隧道数",
        ),
        MobileTextKey::FlavorBannerTitle => pick(
            locale,
            "Platform & Flavor",
            "Plattform & Edition",
            "Plataforma y edición",
            "Plataforma e edição",
            "Платформа и сборка",
            "Platform ve Sürüm",
            "平台与版本",
        ),
        MobileTextKey::FlavorStandardHint => pick(
            locale,
            "Standard (F-Droid FOSS): privacy-first core without SMS, Call Log, or APK Install permissions.",
            "Standard (F-Droid FOSS): ohne SMS-, Anruf- oder APK-Installationsrechte.",
            "Standard (F-Droid FOSS): núcleo privado sin permisos de SMS, llamadas ni instalación.",
            "Standard (F-Droid FOSS): núcleo privado sem permissões de SMS, chamadas ou APK.",
            "Standard (F-Droid FOSS): без разрешений на SMS, звонки и установку APK.",
            "Standard (F-Droid FOSS): SMS, Arama ve APK yükleme izinleri içermez.",
            "Standard（F-Droid 开源版）：精简权限，不包含短信、通话或 APK 安装权限。",
        ),
        MobileTextKey::FlavorFullHint => pick(
            locale,
            "Full APK: enables SMS/MMS/RCS, Call Control + BT HFP, APK push, and full remote input.",
            "Full-APK: aktiviert SMS/RCS, Anrufsteuerung + BT-HFP, APK-Push und Vollzugriff.",
            "APK Full: habilita SMS/MMS/RCS, llamadas + BT HFP, envío APK y control total.",
            "APK Full: ativa SMS/MMS/RCS, chamadas + BT HFP, envio de APK e controle total.",
            "Full APK: доступны SMS/RCS, звонки + BT HFP, отправка APK и полный ввод.",
            "Full APK: SMS/RCS, Arama + BT HFP, APK gönderimi ve tam denetim etkin.",
            "Full 完整版：启用短信/RCS、通话控制与蓝牙 HFP、APK 推送及完整控制。",
        ),
        MobileTextKey::FlavorIosHint => pick(
            locale,
            "iOS / iPadOS: ReplayKit screen broadcast, AppIntents Shortcuts/Back Tap, Keychain & BLE wake.",
            "iOS / iPadOS: ReplayKit-Freigabe, Kurzbefehle/Rückseiten-Tippen, Keychain & BLE-Wake.",
            "iOS / iPadOS: ReplayKit, Atajos/Toque posterior, Llavero y activación BLE.",
            "iOS / iPadOS: ReplayKit, Atalhos/Toque traseiro, Keychain e despertar BLE.",
            "iOS / iPadOS: ReplayKit, быстрые команды, Keychain и пробуждение по BLE.",
            "iOS / iPadOS: ReplayKit yayını, Kestirmeler, Keychain ve BLE uyandırma.",
            "iOS / iPadOS：支持 ReplayKit 录屏、快捷指令/轻点背面、钥匙串与 BLE 唤醒。",
        ),
        MobileTextKey::EmptyPeersHint => pick(
            locale,
            "No trusted peers paired yet. Scan the QR code or enter the 6-digit SAS code on your desk.",
            "Noch keine Geräte gekoppelt. QR-Code scannen oder 6-stelligen SAS-Code eingeben.",
            "Sin dispositivos emparejados. Escanea el QR o introduce el código SAS de 6 dígitos.",
            "Nenhum dispositivo pareado. Escaneie o QR ou digite o código SAS de 6 dígitos.",
            "Нет сопряжённых устройств. Отсканируйте QR или введите 6-значный SAS.",
            "Henüz eşleşmiş cihaz yok. QR kodu tarayın veya 6 haneli SAS kodunu girin.",
            "暂无已配对设备。请扫描二维码或在桌面端输入 6 位 SAS 验证码。",
        ),
        MobileTextKey::ErrorRetryHint => pick(
            locale,
            "Connection interrupted. Check local Wi-Fi or Tailscale and retry.",
            "Verbindung unterbrochen. WLAN oder Tailscale prüfen und erneut versuchen.",
            "Conexión interrumpida. Revisa el Wi-Fi o Tailscale e inténtalo de nuevo.",
            "Conexão interrompida. Verifique o Wi-Fi ou Tailscale e tente novamente.",
            "Соединение прервано. Проверьте Wi-Fi или Tailscale и повторите попытку.",
            "Bağlantı kesildi. Wi-Fi veya Tailscale bağlantısını kontrol edip yeniden deneyin.",
            "连接已中断，请检查局域网或 Tailscale 后重试。",
        ),
        MobileTextKey::RetryLabel => pick(
            locale,
            "Retry",
            "Erneut",
            "Reintentar",
            "Tentar",
            "Повтор",
            "Yeniden",
            "重试",
        ),
        MobileTextKey::PermissionHint => pick(
            locale,
            "Grant local network, notification, and storage access to keep sync active.",
            "Lokales Netzwerk, Benachrichtigungen und Speicherzugriff für Synchronisierung erlauben.",
            "Concede red local, notificaciones y almacenamiento para sincronizar.",
            "Permita rede local, notificações e armazenamento para sincronização contínua.",
            "Разрешите доступ к сети, уведомлениям и файлам для стабильной работы.",
            "Eşitleme için yerel ağ, bildirim ve depolama izinlerini verin.",
            "请授予本地网络、通知与存储权限以保持持续同步。",
        ),
        MobileTextKey::RemoteTitle => pick(
            locale,
            "Remote Control",
            "Fernsteuerung",
            "Control remoto",
            "Controle remoto",
            "Удалённый пульт",
            "Uzaktan Kontrol",
            "远程控制",
        ),
        MobileTextKey::TouchpadTitle => pick(
            locale,
            "Touchpad & Pinch-Zoom",
            "Touchpad & Pinch-Zoom",
            "Panel táctil y zoom",
            "Touchpad e zoom",
            "Тачпад и зум",
            "Dokunmatik Yüzey ve Yakınlaştırma",
            "触控板与双指缩放",
        ),
        MobileTextKey::TouchpadHint => pick(
            locale,
            "Tap or drag inside the surface to move the cursor on the active peer.",
            "Tippen oder ziehen, um den Mauszeiger auf dem aktiven Gerät zu bewegen.",
            "Toca o arrastra aquí para mover el cursor en el equipo activo.",
            "Toque ou arraste aqui para mover o cursor no dispositivo ativo.",
            "Касайтесь или проводите пальцем для управления курсором устройства.",
            "Etkin cihazdaki imleci yönetmek için dokunun veya sürükleyin.",
            "在此区域点击或滑动即可控制当前设备的光标。",
        ),
        MobileTextKey::LeftClickLabel => pick(
            locale,
            "Left Click",
            "Linksklick",
            "Clic izq.",
            "Clique esq.",
            "Левый клик",
            "Sol Tık",
            "左键单击",
        ),
        MobileTextKey::RightClickLabel => pick(
            locale,
            "Right Click",
            "Rechtsklick",
            "Clic der.",
            "Clique dir.",
            "Правый клик",
            "Sağ Tık",
            "右键单击",
        ),
        MobileTextKey::PinchZoomLabel => pick(
            locale,
            "Pinch-Zoom",
            "Pinch-Zoom",
            "Zoom táctil",
            "Zoom pinça",
            "Масштаб щипком",
            "Sıkıştırma Yakınlaştırması",
            "双指缩放倍率",
        ),
        MobileTextKey::PinchResetLabel => pick(
            locale,
            "Reset 1.0x",
            "1,0x Reset",
            "Restablecer 1.0x",
            "Redefinir 1.0x",
            "Сброс 1.0x",
            "1.0x Sıfırla",
            "重置 1.0x",
        ),
        MobileTextKey::KeyboardTitle => pick(
            locale,
            "Virtual & USB Keyboard",
            "Virtuelle & USB-Tastatur",
            "Teclado virtual y USB",
            "Teclado virtual e USB",
            "Виртуальная и USB-клавиатура",
            "Sanal ve USB Klavye",
            "虚拟与 USB 键盘",
        ),
        MobileTextKey::KeyInputPlaceholder => pick(
            locale,
            "Type text or key sequence…",
            "Text oder Tastenfolge eingeben…",
            "Escribe texto o secuencia de teclas…",
            "Digite texto ou sequência de teclas…",
            "Введите текст или клавиши…",
            "Metin veya tuş dizisi yazın…",
            "输入文本或按键序列…",
        ),
        MobileTextKey::SendKeyLabel => pick(
            locale,
            "Send",
            "Senden",
            "Enviar",
            "Enviar",
            "Отпр.",
            "Gönder",
            "发送",
        ),
        MobileTextKey::UsbLayoutLabel => pick(
            locale,
            "USB Keyboard Layout (ISO / Regional)",
            "USB-Tastaturlayout (ISO / Regional)",
            "Distribución de teclado USB (ISO)",
            "Layout de teclado USB (ISO)",
            "Раскладка USB-клавиатуры (ISO)",
            "USB Klavye Düzeni (ISO)",
            "USB 键盘布局（ISO / 区域）",
        ),
        MobileTextKey::DpadTitle => pick(
            locale,
            "Virtual D-Pad & Gamepad",
            "Steuerkreuz & Gamepad",
            "Cruceta y mando",
            "Direcional e Controle",
            "Крестовина и геймпад",
            "Yön Tuşları ve Oyun Kumandası",
            "虚拟方向键与手柄",
        ),
        MobileTextKey::GamepadModeLabel => pick(
            locale,
            "Gamepad Transport",
            "Gamepad-Transport",
            "Transporte de mando",
            "Transporte do controle",
            "Режим геймпада",
            "Kumanda Aktarımı",
            "手柄传输模式",
        ),
        MobileTextKey::GamepadQuicLabel => pick(
            locale, "QUIC", "QUIC", "QUIC", "QUIC", "QUIC", "QUIC", "QUIC",
        ),
        MobileTextKey::GamepadBtLabel => pick(
            locale,
            "Bluetooth HID",
            "Bluetooth HID",
            "Bluetooth HID",
            "Bluetooth HID",
            "Bluetooth HID",
            "Bluetooth HID",
            "蓝牙 HID",
        ),
        MobileTextKey::FilesTitle => pick(
            locale,
            "Files & Media",
            "Dateien & Medien",
            "Archivos y multimedia",
            "Arquivos e mídia",
            "Файлы и медиа",
            "Dosyalar ve Medya",
            "文件与媒体",
        ),
        MobileTextKey::FileShelfTitle => pick(
            locale,
            "File Shelf",
            "Dateiablage",
            "Bandeja de archivos",
            "Bandeja de arquivos",
            "Полка файлов",
            "Dosya Rafı",
            "文件架",
        ),
        MobileTextKey::ShareSheetLabel => pick(
            locale,
            "Open Share Sheet",
            "Teilen-Menü",
            "Hoja de compartir",
            "Compartilhar",
            "Поделиться",
            "Paylaşım Sayfası",
            "打开系统分享",
        ),
        MobileTextKey::EmptyFilesHint => pick(
            locale,
            "No transfers queued. Open the Share Sheet or Drop below to stage files.",
            "Keine Übertragungen aktiv. Teilen-Menü oder Drop unten nutzen.",
            "Sin transferencias en cola. Usa compartir o Drop abajo.",
            "Sem transferências na fila. Use Compartilhar ou Drop abaixo.",
            "Очередь пуста. Используйте «Поделиться» или Drop ниже.",
            "Kuyrukta aktarım yok. Paylaşım sayfasını veya Drop alanını kullanın.",
            "当前没有传输任务，可点击“打开系统分享”或下方暂存区添加。",
        ),
        MobileTextKey::PhotoBackupTitle => pick(
            locale,
            "Album Photo Backup",
            "Alben-Fotosicherung",
            "Copia de álbumes de fotos",
            "Backup de álbuns de fotos",
            "Резервное копирование альбомов",
            "Albüm Fotoğraf Yedeği",
            "相册照片增量备份",
        ),
        MobileTextKey::BackupStartLabel => pick(
            locale,
            "Start Backup",
            "Sicherung starten",
            "Iniciar copia",
            "Iniciar backup",
            "Начать копию",
            "Yedeği Başlat",
            "开始备份",
        ),
        MobileTextKey::BackupPauseLabel => pick(
            locale,
            "Pause Backup",
            "Pausieren",
            "Pausar copia",
            "Pausar backup",
            "Пауза",
            "Duraklat",
            "暂停备份",
        ),
        MobileTextKey::BackupSyncedLabel => pick(
            locale,
            "Synced",
            "Gesichert",
            "Sincronizadas",
            "Sincronizadas",
            "Синхронизировано",
            "Eşitlenen",
            "已备份",
        ),
        MobileTextKey::BackupPendingLabel => pick(
            locale,
            "Pending",
            "Ausstehend",
            "Pendientes",
            "Pendentes",
            "В очереди",
            "Bekleyen",
            "待同步",
        ),
        MobileTextKey::MediaSharingTitle => pick(
            locale,
            "Media & Sensor Sharing",
            "Medien- & Sensorfreigabe",
            "Compartir pantalla y audio",
            "Compartilhar tela e mídia",
            "Трансляция экрана и звука",
            "Medya ve Sensör Paylaşımı",
            "媒体与传感器共享",
        ),
        MobileTextKey::ShareScreenLabel => pick(
            locale,
            "Screen Mirror",
            "Bildschirm spiegeln",
            "Duplicar pantalla",
            "Espelhar tela",
            "Трансляция экрана",
            "Ekran Yansıtma",
            "屏幕镜像",
        ),
        MobileTextKey::ShareCameraLabel => pick(
            locale,
            "Virtual Camera",
            "Virtuelle Kamera",
            "Cámara virtual",
            "Câmera virtual",
            "Виртуальная камера",
            "Sanal Kamera",
            "虚拟摄像头",
        ),
        MobileTextKey::ShareAudioLabel => pick(
            locale,
            "Audio Stream",
            "Audiostream",
            "Flujo de audio",
            "Fluxo de áudio",
            "Поток аудио",
            "Ses Akışı",
            "音频串流",
        ),
        MobileTextKey::ClipboardDropTitle => pick(
            locale,
            "Clipboard & Drop",
            "Zwischenablage & Drop",
            "Portapapeles y Drop",
            "Área de transf. e Drop",
            "Буфер и Drop",
            "Pano ve Drop",
            "剪贴板与暂存区",
        ),
        MobileTextKey::DropPlaceholder => pick(
            locale,
            "Write a Drop note or snippet…",
            "Drop-Notiz oder Snippet eingeben…",
            "Escribe una nota o enlace en Drop…",
            "Escreva uma nota ou snippet no Drop…",
            "Введите заметку или фрагмент для Drop…",
            "Bir Drop notu veya metin yazın…",
            "输入暂存区便签或链接…",
        ),
        MobileTextKey::PostDropLabel => pick(
            locale,
            "Post Drop",
            "Drop senden",
            "Publicar Drop",
            "Enviar Drop",
            "В Drop",
            "Drop Gönder",
            "发送到暂存区",
        ),
        MobileTextKey::SyncClipboardLabel => pick(
            locale,
            "Sync Clipboard",
            "Pano/Ablage abgleichen",
            "Sincronizar",
            "Sincronizar",
            "В буфер",
            "Panoyu Eşitle",
            "同步剪贴板",
        ),
        MobileTextKey::SettingsTitle => pick(
            locale,
            "Settings & Debug",
            "Einstellungen & Diagnose",
            "Ajustes y Diagnóstico",
            "Ajustes e Diagnóstico",
            "Настройки и диагностика",
            "Ayarlar ve Tanılama",
            "设置与诊断",
        ),
        MobileTextKey::LanguageLabel => pick(
            locale, "Language", "Sprache", "Idioma", "Idioma", "Язык", "Dil", "语言",
        ),
        MobileTextKey::ThemeLabel => pick(
            locale,
            "UI Style",
            "Oberflächen-Stil",
            "Estilo visual",
            "Estilo da interface",
            "Стиль интерфейса",
            "Arayüz Stili",
            "界面风格",
        ),
        MobileTextKey::ThemeM3Label => pick(
            locale,
            "Material 3",
            "Material 3",
            "Material 3",
            "Material 3",
            "Material 3",
            "Material 3",
            "Material 3",
        ),
        MobileTextKey::ThemeCupertinoLabel => pick(
            locale,
            "Cupertino",
            "Cupertino",
            "Cupertino",
            "Cupertino",
            "Cupertino",
            "Cupertino",
            "Cupertino",
        ),
        MobileTextKey::ColorModeLabel => pick(
            locale,
            "Color Mode",
            "Farbmodus",
            "Modo de color",
            "Modo de cor",
            "Цветовая тема",
            "Renk Modu",
            "色彩模式",
        ),
        MobileTextKey::ModeSystemLabel => pick(
            locale,
            "System",
            "System",
            "Sistema",
            "Sistema",
            "Система",
            "Sistem",
            "跟随系统",
        ),
        MobileTextKey::ModeLightLabel => pick(
            locale,
            "Light",
            "Hell",
            "Claro",
            "Claro",
            "Светлая",
            "Açık",
            "浅色",
        ),
        MobileTextKey::ModeDarkLabel => pick(
            locale,
            "Dark",
            "Dunkel",
            "Oscuro",
            "Escuro",
            "Тёмная",
            "Koyu",
            "深色",
        ),
        MobileTextKey::SecurityTitle => pick(
            locale,
            "Biometric & Keystore",
            "Biometrie & Keystore",
            "Biometría y Keystore",
            "Biometria e Keystore",
            "Биометрия и ключи",
            "Biyometri ve Anahtarlık",
            "生物识别与密钥库",
        ),
        MobileTextKey::BiometricLockLabel => pick(
            locale,
            "Require Biometric Unlock",
            "Biometrische Entsperrung aktivieren",
            "Exigir desbloqueo biométrico",
            "Exigir desbloqueio biométrico",
            "Требовать биометрию",
            "Biyometrik Kilit Açma",
            "启用生物识别解锁",
        ),
        MobileTextKey::DiagnosticsTitle => pick(
            locale,
            "Redacted Diagnostics",
            "Geschwärzte Diagnose",
            "Diagnóstico redactado",
            "Diagnóstico mascarado",
            "Очищенная диагностика",
            "Maskelenmiş Tanılama",
            "脱敏诊断日志",
        ),
        MobileTextKey::RefreshDiagLabel => pick(
            locale,
            "Refresh",
            "Aktualisieren",
            "Actualizar",
            "Atualizar",
            "Обновить",
            "Yenile",
            "刷新",
        ),
        MobileTextKey::CopyDiagLabel => pick(
            locale,
            "Copy Redacted",
            "Bericht kopieren",
            "Copiar informe",
            "Copiar relatório",
            "Копировать отчёт",
            "Raporu Kopyala",
            "复制脱敏报告",
        ),
        MobileTextKey::DiagnosticsConsentLabel => pick(
            locale,
            "Include verbose diagnostics & export locally",
            "Ausführliche Diagnose lokal exportieren",
            "Incluir diagnóstico y exportar en local",
            "Incluir diagnóstico e exportar localmente",
            "Экспортировать подробный отчёт локально",
            "Ayrıntılı tanılamayı yerel olarak dışa aktar",
            "包含详细诊断信息并本地导出",
        ),
        MobileTextKey::DiagnosticsConsentDesc => pick(
            locale,
            "Secrets, keys, SAS/OTP codes, emails, and user paths stay redacted.",
            "Geheimnisse, Schlüssel, SAS/OTP, E-Mails und Pfade bleiben geschwärzt.",
            "Claves, tokens, códigos SAS/OTP, correos y rutas quedan ocultos.",
            "Segredos, chaves, códigos SAS/OTP, e-mails e caminhos ficam ocultos.",
            "Ключи, токены, коды SAS/OTP, почта и пути пользователей скрываются.",
            "Gizli anahtarlar, belirteçler, SAS/OTP, e-posta ve yollar maskelenir.",
            "密钥、令牌、SAS/OTP 验证码、邮箱和用户路径将保持脱敏。",
        ),
        MobileTextKey::ExportDiagLabel => pick(
            locale,
            "Export Redacted Bundle",
            "Geschwärztes Paket exportieren",
            "Exportar paquete redactado",
            "Exportar pacote mascarado",
            "Экспорт очищенного пакета",
            "Maskelenmiş Paketi Dışa Aktar",
            "导出脱敏诊断包",
        ),
        MobileTextKey::ReportIssueLabel => pick(
            locale,
            "Report Issue",
            "Problem melden",
            "Reportar problema",
            "Relatar problema",
            "Сообщить об ошибке",
            "Sorun Bildir",
            "报告问题",
        ),
        MobileTextKey::SendFeedbackLabel => pick(
            locale,
            "Send Feedback",
            "Feedback senden",
            "Enviar comentarios",
            "Enviar feedback",
            "Отправить отзыв",
            "Geri Bildirim Gönder",
            "发送反馈",
        ),
        MobileTextKey::ConsentRequiredHint => pick(
            locale,
            "Consent required before exporting diagnostic bundle.",
            "Vor dem Export ist eine ausdrückliche Zustimmung erforderlich.",
            "Se requiere consentimiento antes de exportar el diagnóstico.",
            "É necessário consentimento antes de exportar o diagnóstico.",
            "Перед экспортом отчёта требуется явное согласие.",
            "Tanılama paketini dışa aktarmadan önce onay gerekir.",
            "导出诊断包前必须先勾选确认同意。",
        ),
        MobileTextKey::ExportedBundleLabel => pick(
            locale,
            "Exported bundle",
            "Exportiertes Paket",
            "Paquete exportado",
            "Pacote exportado",
            "Экспортированный пакет",
            "Dışa aktarılan paket",
            "已导出诊断包",
        ),
        MobileTextKey::IssueUrlReadyLabel => pick(
            locale,
            "Pre-filled GitHub issue URL ready",
            "Vorausgefüllte GitHub-Issue-URL bereit",
            "URL de incidencia de GitHub lista",
            "URL pré-preenchida do GitHub pronta",
            "Предзаполненный URL для GitHub готов",
            "Ön doldurulmuş GitHub sorun URL'si hazır",
            "已生成预填 GitHub 问题链接",
        ),
    }
}

pub fn apply_strings_to_window(
    window: &KonnextMobileWindow,
    locale: MobileLocale,
    style: MobileThemeStyle,
    flavor: MobileFlavor,
    status: ConnectionStatus,
) {
    let s = window.global::<MobileStrings>();
    s.set_app_title("Konnext".into());
    let style_label = match style {
        MobileThemeStyle::Material3 => t(locale, MobileTextKey::ThemeM3Label),
        MobileThemeStyle::Cupertino => t(locale, MobileTextKey::ThemeCupertinoLabel),
    };
    s.set_style_badge(style_label.into());
    s.set_nav_overview(t(locale, MobileTextKey::NavOverview).into());
    s.set_nav_remote(t(locale, MobileTextKey::NavRemote).into());
    s.set_nav_files(t(locale, MobileTextKey::NavFiles).into());
    s.set_nav_settings(t(locale, MobileTextKey::NavSettings).into());
    s.set_overview_title(t(locale, MobileTextKey::OverviewTitle).into());
    s.set_device_status_title(t(locale, MobileTextKey::DeviceStatusTitle).into());

    let status_text = match status {
        ConnectionStatus::Ready => t(locale, MobileTextKey::StatusReady),
        ConnectionStatus::Discovering => t(locale, MobileTextKey::StatusDiscovering),
        ConnectionStatus::Connected => t(locale, MobileTextKey::StatusConnected),
        ConnectionStatus::Offline => t(locale, MobileTextKey::StatusOffline),
        ConnectionStatus::Error => t(locale, MobileTextKey::StatusError),
    };
    s.set_status_badge_text(status_text.into());
    s.set_pairing_title(t(locale, MobileTextKey::PairingTitle).into());
    s.set_sas_label(t(locale, MobileTextKey::SasLabel).into());
    s.set_refresh_pair_label(t(locale, MobileTextKey::RefreshPairLabel).into());
    s.set_phone_to_phone_label(t(locale, MobileTextKey::PhoneToPhoneLabel).into());
    s.set_phone_to_phone_desc(t(locale, MobileTextKey::PhoneToPhoneDesc).into());
    s.set_active_peer_label(t(locale, MobileTextKey::ActivePeerLabel).into());
    s.set_quick_actions_title(t(locale, MobileTextKey::QuickActionsTitle).into());
    s.set_action_clipboard(t(locale, MobileTextKey::ActionClipboard).into());
    s.set_action_find(t(locale, MobileTextKey::ActionFind).into());
    s.set_action_lock(t(locale, MobileTextKey::ActionLock).into());
    s.set_phonenet_title(t(locale, MobileTextKey::PhoneNetTitle).into());
    s.set_phonenet_desc(t(locale, MobileTextKey::PhoneNetDesc).into());
    s.set_phonenet_rx_label(t(locale, MobileTextKey::PhoneNetRx).into());
    s.set_phonenet_tx_label(t(locale, MobileTextKey::PhoneNetTx).into());
    s.set_phonenet_tunnels_label(t(locale, MobileTextKey::PhoneNetTunnels).into());
    s.set_flavor_banner_title(t(locale, MobileTextKey::FlavorBannerTitle).into());
    let flavor_hint = match flavor {
        MobileFlavor::Standard => t(locale, MobileTextKey::FlavorStandardHint),
        MobileFlavor::Full => t(locale, MobileTextKey::FlavorFullHint),
        MobileFlavor::Ios => t(locale, MobileTextKey::FlavorIosHint),
    };
    s.set_flavor_hint(flavor_hint.into());
    s.set_empty_peers_hint(t(locale, MobileTextKey::EmptyPeersHint).into());
    s.set_error_retry_hint(t(locale, MobileTextKey::ErrorRetryHint).into());
    s.set_retry_label(t(locale, MobileTextKey::RetryLabel).into());
    s.set_permission_hint(t(locale, MobileTextKey::PermissionHint).into());

    s.set_remote_title(t(locale, MobileTextKey::RemoteTitle).into());
    s.set_touchpad_title(t(locale, MobileTextKey::TouchpadTitle).into());
    s.set_touchpad_hint(t(locale, MobileTextKey::TouchpadHint).into());
    s.set_left_click_label(t(locale, MobileTextKey::LeftClickLabel).into());
    s.set_right_click_label(t(locale, MobileTextKey::RightClickLabel).into());
    s.set_pinch_zoom_label(t(locale, MobileTextKey::PinchZoomLabel).into());
    s.set_pinch_reset_label(t(locale, MobileTextKey::PinchResetLabel).into());
    s.set_keyboard_title(t(locale, MobileTextKey::KeyboardTitle).into());
    s.set_key_input_placeholder(t(locale, MobileTextKey::KeyInputPlaceholder).into());
    s.set_send_key_label(t(locale, MobileTextKey::SendKeyLabel).into());
    s.set_usb_layout_label(t(locale, MobileTextKey::UsbLayoutLabel).into());
    s.set_dpad_title(t(locale, MobileTextKey::DpadTitle).into());
    s.set_gamepad_mode_label(t(locale, MobileTextKey::GamepadModeLabel).into());
    s.set_gamepad_quic_label(t(locale, MobileTextKey::GamepadQuicLabel).into());
    s.set_gamepad_bt_label(t(locale, MobileTextKey::GamepadBtLabel).into());

    s.set_files_title(t(locale, MobileTextKey::FilesTitle).into());
    s.set_file_shelf_title(t(locale, MobileTextKey::FileShelfTitle).into());
    s.set_share_sheet_label(t(locale, MobileTextKey::ShareSheetLabel).into());
    s.set_empty_files_hint(t(locale, MobileTextKey::EmptyFilesHint).into());
    s.set_photo_backup_title(t(locale, MobileTextKey::PhotoBackupTitle).into());
    s.set_backup_start_label(t(locale, MobileTextKey::BackupStartLabel).into());
    s.set_backup_pause_label(t(locale, MobileTextKey::BackupPauseLabel).into());
    s.set_backup_synced_label(t(locale, MobileTextKey::BackupSyncedLabel).into());
    s.set_backup_pending_label(t(locale, MobileTextKey::BackupPendingLabel).into());
    s.set_media_sharing_title(t(locale, MobileTextKey::MediaSharingTitle).into());
    s.set_share_screen_label(t(locale, MobileTextKey::ShareScreenLabel).into());
    s.set_share_camera_label(t(locale, MobileTextKey::ShareCameraLabel).into());
    s.set_share_audio_label(t(locale, MobileTextKey::ShareAudioLabel).into());
    s.set_clipboard_drop_title(t(locale, MobileTextKey::ClipboardDropTitle).into());
    s.set_drop_placeholder(t(locale, MobileTextKey::DropPlaceholder).into());
    s.set_post_drop_label(t(locale, MobileTextKey::PostDropLabel).into());
    s.set_sync_clipboard_label(t(locale, MobileTextKey::SyncClipboardLabel).into());

    apply_settings_strings(&s, locale);
}

fn apply_settings_strings(s: &MobileStrings<'_>, locale: MobileLocale) {
    s.set_settings_title(t(locale, MobileTextKey::SettingsTitle).into());
    s.set_language_label(t(locale, MobileTextKey::LanguageLabel).into());
    s.set_theme_label(t(locale, MobileTextKey::ThemeLabel).into());
    s.set_theme_m3_label(t(locale, MobileTextKey::ThemeM3Label).into());
    s.set_theme_cupertino_label(t(locale, MobileTextKey::ThemeCupertinoLabel).into());
    s.set_color_mode_label(t(locale, MobileTextKey::ColorModeLabel).into());
    s.set_mode_system_label(t(locale, MobileTextKey::ModeSystemLabel).into());
    s.set_mode_light_label(t(locale, MobileTextKey::ModeLightLabel).into());
    s.set_mode_dark_label(t(locale, MobileTextKey::ModeDarkLabel).into());
    s.set_security_title(t(locale, MobileTextKey::SecurityTitle).into());
    s.set_biometric_lock_label(t(locale, MobileTextKey::BiometricLockLabel).into());
    s.set_diagnostics_title(t(locale, MobileTextKey::DiagnosticsTitle).into());
    s.set_refresh_diag_label(t(locale, MobileTextKey::RefreshDiagLabel).into());
    s.set_copy_diag_label(t(locale, MobileTextKey::CopyDiagLabel).into());
    s.set_diagnostics_consent_label(t(locale, MobileTextKey::DiagnosticsConsentLabel).into());
    s.set_diagnostics_consent_desc(t(locale, MobileTextKey::DiagnosticsConsentDesc).into());
    s.set_export_diag_label(t(locale, MobileTextKey::ExportDiagLabel).into());
    s.set_report_issue_label(t(locale, MobileTextKey::ReportIssueLabel).into());
    s.set_send_feedback_label(t(locale, MobileTextKey::SendFeedbackLabel).into());
    s.set_consent_required_hint(t(locale, MobileTextKey::ConsentRequiredHint).into());
    s.set_exported_bundle_label(t(locale, MobileTextKey::ExportedBundleLabel).into());
    s.set_issue_url_ready_label(t(locale, MobileTextKey::IssueUrlReadyLabel).into());
}
