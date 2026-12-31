//! What the 系统工具 modules add outside their pages: search commands and global hotkeys.

use std::collections::BTreeMap;

/// (id, name) as the launcher search lists them.
pub const COMMANDS: [(&str, &str); 16] = [
    ("claude", "Claude 工作台"),
    ("keep-awake", "保持唤醒（开/关）"),
    ("monitor", "系统监控悬浮条（开/关）"),
    ("monitor-through", "系统监控鼠标穿透（开/关）"),
    ("open:monitor", "打开系统监控页面"),
    ("open:keep-awake", "打开保持唤醒页面"),
    ("open:topmost", "打开窗口置顶页面"),
    ("open:env-vars", "打开环境变量页面"),
    ("open:startup", "打开启动项页面"),
    ("open:processes", "打开进程页面"),
    ("open:services", "打开本地服务页面"),
    ("open:sound", "打开声音与亮度页面"),
    ("open:color", "打开颜色页面"),
    ("open:history", "打开截图历史页面"),
    ("next-output", "切换到下一个输出设备"),
    ("mic-mute", "麦克风静音（开/关）"),
];

/// (id, label) of the hotkeys the settings page records; all are unset by default.
pub const HOTKEYS: [(&str, &str); 7] = [
    ("topmost", "切换当前窗口置顶"),
    ("monitor", "显示/隐藏系统监控"),
    ("monitor-through", "切换系统监控鼠标穿透"),
    ("next-output", "切换到下一个输出设备"),
    ("mic-mute", "麦克风静音（开/关）"),
    ("brightness-up", "亮度 +10"),
    ("brightness-down", "亮度 -10"),
];

/// The old version's file, so its recorded hotkeys carry over.
const FILE: &str = "module-hotkeys";

pub fn hotkeys() -> BTreeMap<String, String> {
    crate::store::load_json(FILE)
}

pub fn set_hotkey(id: &str, text: String) -> Result<(), String> {
    crate::store::update_json(FILE, |map: &mut BTreeMap<String, String>| {
        map.insert(id.into(), text);
    })
    .map(|_| ())
    .map_err(|e| format!("保存失败：{e}"))
}
