//! Interface locales and a small core message catalog.
//!
//! The full UI dictionary lives with the frontend; this module keeps the locale
//! resolution rules and the strings core/backend errors need (C# `L.T` parity).

use serde::{Deserialize, Serialize};

use crate::settings::AppLanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    En,
    Ru,
    Zh,
}

impl Locale {
    pub const ALL: [Locale; 3] = [Self::En, Self::Ru, Self::Zh];

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
            Self::Zh => "zh",
        }
    }

    pub fn setting_language(self) -> AppLanguage {
        match self {
            Self::En => AppLanguage::English,
            Self::Ru => AppLanguage::Russian,
            Self::Zh => AppLanguage::Chinese,
        }
    }

    /// Parses short codes ("en", "ru", "zh") or full setting names.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "en" | "eng" | "english" => Some(Self::En),
            "ru" | "rus" | "russian" => Some(Self::Ru),
            "zh" | "zho" | "chi" | "chinese" => Some(Self::Zh),
            _ => None,
        }
    }

    /// System language fallback matching `Localizer.SystemLanguage`: only the
    /// two-letter language subtag decides, everything else falls back to English.
    pub fn from_system_language(tag: &str) -> Self {
        let normalized = tag.trim().to_ascii_lowercase().replace('_', "-");
        let primary = normalized.split('-').next().unwrap_or("");
        match primary {
            "ru" => Self::Ru,
            "zh" => Self::Zh,
            _ => Self::En,
        }
    }

    /// Stored interface language when valid, otherwise the system language.
    pub fn resolve(stored: Option<&str>, system_language_tag: &str) -> Self {
        stored
            .and_then(Self::parse)
            .unwrap_or_else(|| Self::from_system_language(system_language_tag))
    }
}

impl From<AppLanguage> for Locale {
    fn from(language: AppLanguage) -> Self {
        match language {
            AppLanguage::English => Self::En,
            AppLanguage::Russian => Self::Ru,
            AppLanguage::Chinese => Self::Zh,
        }
    }
}

impl From<Locale> for AppLanguage {
    fn from(locale: Locale) -> Self {
        locale.setting_language()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub key: &'static str,
    pub en: &'static str,
    pub ru: &'static str,
    pub zh: &'static str,
}

impl Message {
    pub fn text(self, locale: Locale) -> &'static str {
        match locale {
            Locale::En => self.en,
            Locale::Ru => self.ru,
            Locale::Zh => self.zh,
        }
    }
}

/// Core status/error strings shared by the tray, panel and privileged backend.
pub const MESSAGES: &[Message] = &[
    Message {
        key: "status.applied",
        en: "Applied",
        ru: "Применено",
        zh: "已应用",
    },
    Message {
        key: "status.declined",
        en: "Declined",
        ru: "Отклонено",
        zh: "已取消",
    },
    Message {
        key: "status.busy",
        en: "Busy",
        ru: "Занято",
        zh: "正在处理",
    },
    Message {
        key: "status.failed",
        en: "Failed",
        ru: "Ошибка",
        zh: "失败",
    },
    Message {
        key: "error.performance.ac_required",
        en: "Performance mode is available only when AC power is connected.",
        ru: "Производительный режим доступен только при подключённом источнике питания.",
        zh: "高性能模式只能在接通电源时使用。",
    },
    Message {
        key: "error.performance.battery_low",
        en: "Performance mode requires at least 20% battery charge.",
        ru: "Для производительного режима заряд батареи должен быть не менее 20%.",
        zh: "高性能模式要求电池电量不低于 20%。",
    },
    Message {
        key: "busy.sensor_refresh",
        en: "Refreshing hardware sensors. Wait a moment and try again.",
        ru: "Обновляются данные датчиков. Подождите пару секунд и повторите.",
        zh: "正在刷新硬件读数，请稍候再试。",
    },
    Message {
        key: "busy.another_setting",
        en: "Another setting is still being applied. Wait a moment and try again.",
        ru: "Другая настройка ещё применяется. Подождите пару секунд и повторите.",
        zh: "另一项设置正在应用，请稍候再试。",
    },
    Message {
        key: "error.command.unconfirmed",
        en: "The setting may still be applying. Check its state in a few seconds.",
        ru: "Настройка, возможно, ещё применяется. Проверьте состояние через несколько секунд.",
        zh: "设置可能仍在应用中，请几秒后查看状态。",
    },
    Message {
        key: "error.command.not_picked_up",
        en: "The background task did not respond in time and the command was cancelled. Please try again.",
        ru: "Фоновая задача не ответила вовремя, команда отменена. Повторите попытку.",
        zh: "后台任务未及时响应，命令已取消，请重试。",
    },
    Message {
        key: "error.command.failed",
        en: "The hardware command failed.",
        ru: "Команда оборудования не выполнена.",
        zh: "硬件命令执行失败。",
    },
    Message {
        key: "error.apply.not_applied",
        en: "The setting was not applied. See the log for details.",
        ru: "Настройка не применилась. Подробности в журнале.",
        zh: "设置未生效，详情见日志。",
    },
    Message {
        key: "error.apply.start_failed",
        en: "Could not start applying the setting.",
        ru: "Не удалось запустить применение настройки.",
        zh: "无法启动设置的应用过程。",
    },
    Message {
        key: "error.update.foreign_host",
        en: "The update file came from a foreign address. The download was stopped.",
        ru: "Файл обновления пришёл с чужого адреса. Загрузка остановлена.",
        zh: "更新文件来自其他地址，已停止下载。",
    },
    Message {
        key: "error.update.size_mismatch",
        en: "The downloaded update size does not match the release asset.",
        ru: "Размер загруженного обновления не совпадает с размером файла релиза.",
        zh: "更新文件大小与发布信息不一致。",
    },
    Message {
        key: "error.update.invalid_file",
        en: "The downloaded update file is invalid.",
        ru: "Загруженный файл обновления повреждён.",
        zh: "更新文件无效。",
    },
    Message {
        key: "error.update.missing_checksum",
        en: "The release is missing a valid SHA-256 checksum.",
        ru: "В релизе отсутствует корректная контрольная сумма SHA-256.",
        zh: "发布信息缺少有效的 SHA-256 校验和。",
    },
    Message {
        key: "error.update.checksum_mismatch",
        en: "The application update checksum does not match.",
        ru: "Контрольная сумма обновления приложения не совпадает.",
        zh: "更新文件校验和不匹配。",
    },
    Message {
        key: "error.update.version_mismatch",
        en: "The downloaded application version does not match the release.",
        ru: "Версия загруженного приложения не совпадает с версией релиза.",
        zh: "更新文件版本与发布版本不一致。",
    },
    Message {
        key: "error.archive.unsafe_path",
        en: "The driver archive contains an unsafe path.",
        ru: "Архив драйверов содержит небезопасный путь.",
        zh: "驱动压缩包包含不安全的路径。",
    },
    Message {
        key: "error.archive.too_large",
        en: "The driver archive is too large to extract.",
        ru: "Архив драйверов слишком велик для распаковки.",
        zh: "驱动压缩包解压后体积过大。",
    },
    Message {
        key: "error.archive.too_many_files",
        en: "The driver archive contains too many files.",
        ru: "Архив драйверов содержит слишком много файлов.",
        zh: "驱动压缩包里的文件太多。",
    },
    Message {
        key: "error.archive.too_many_archives",
        en: "The driver archive contains too many nested archives.",
        ru: "Архив драйверов содержит слишком много вложенных архивов.",
        zh: "驱动压缩包里的嵌套压缩包过多。",
    },
    Message {
        key: "error.archive.symlink",
        en: "The driver archive contains an unsafe symbolic link.",
        ru: "Архив драйверов содержит небезопасную ссылку.",
        zh: "驱动压缩包包含不安全的符号链接。",
    },
    Message {
        key: "error.archive.oversized_file",
        en: "The driver archive contains an oversized file.",
        ru: "Архив драйверов содержит слишком большой файл.",
        zh: "驱动压缩包里有超大文件。",
    },
];

pub fn lookup(locale: Locale, key: &str) -> Option<&'static str> {
    MESSAGES
        .iter()
        .find(|message| message.key == key)
        .map(|message| message.text(locale))
}

/// Looks up a key; unknown keys are returned unchanged so logs stay useful.
pub fn text(locale: Locale, key: &'static str) -> &'static str {
    lookup(locale, key).unwrap_or(key)
}

/// Looks up a key and substitutes `{0}`, `{1}`, ... placeholders with `args`.
pub fn format(locale: Locale, key: &str, args: &[&str]) -> String {
    let Some(template) = lookup(locale, key) else {
        return key.to_string();
    };
    let mut output = template.to_string();
    for (index, value) in args.iter().enumerate() {
        output = output.replace(&format!("{{{index}}}"), value);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_codes_and_names() {
        assert_eq!(Locale::En.code(), "en");
        assert_eq!(Locale::Ru.code(), "ru");
        assert_eq!(Locale::Zh.code(), "zh");
        assert_eq!(Locale::parse("zh-cn"), None);
        assert_eq!(Locale::parse("Chinese"), Some(Locale::Zh));
        assert_eq!(Locale::parse(" EN "), Some(Locale::En));
        assert_eq!(Locale::Ru.code(), "ru");
    }

    #[test]
    fn system_language_fallback_matches_csharp() {
        assert_eq!(Locale::from_system_language("ru-RU"), Locale::Ru);
        assert_eq!(Locale::from_system_language("RU"), Locale::Ru);
        assert_eq!(Locale::from_system_language("zh-CN"), Locale::Zh);
        assert_eq!(Locale::from_system_language("zh_CN_X"), Locale::Zh);
        assert_eq!(Locale::from_system_language("en-US"), Locale::En);
        assert_eq!(Locale::from_system_language("de-DE"), Locale::En);
        assert_eq!(Locale::from_system_language(""), Locale::En);
        assert_eq!(Locale::from_system_language("zhx"), Locale::En);
    }

    #[test]
    fn stored_language_wins_only_when_valid() {
        assert_eq!(Locale::resolve(Some("Russian"), "zh-CN"), Locale::Ru);
        assert_eq!(Locale::resolve(Some("Chinese"), "en-US"), Locale::Zh);
        assert_eq!(Locale::resolve(Some("Klingon"), "ru-RU"), Locale::Ru);
        assert_eq!(Locale::resolve(Some(""), "zh-CN"), Locale::Zh);
        assert_eq!(Locale::resolve(None, "de-DE"), Locale::En);
        assert_eq!(Locale::from(AppLanguage::Russian), Locale::Ru);
        assert_eq!(Locale::Zh.setting_language(), AppLanguage::Chinese);
    }

    #[test]
    fn catalog_lookup_and_format() {
        assert_eq!(lookup(Locale::En, "status.applied"), Some("Applied"));
        assert_eq!(lookup(Locale::Zh, "status.applied"), Some("已应用"));
        assert_eq!(lookup(Locale::Ru, "missing.key"), None);
        assert_eq!(text(Locale::En, "missing.key"), "missing.key");
        assert_eq!(
            lookup(Locale::En, "error.performance.ac_required"),
            Some("Performance mode is available only when AC power is connected.")
        );
        assert_eq!(
            format(Locale::En, "error.update.foreign_host", &[]),
            "The update file came from a foreign address. The download was stopped."
        );
        assert_eq!(format(Locale::En, "missing", &["x"]), "missing");
        // All catalog entries are non-empty in every locale and unique by key.
        let mut keys = std::collections::HashSet::new();
        for message in MESSAGES {
            assert!(keys.insert(message.key), "duplicate key {}", message.key);
            assert!(!message.en.is_empty());
            assert!(!message.ru.is_empty());
            assert!(!message.zh.is_empty());
        }
    }
}
