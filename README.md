# seedtoolbox-rs

## OCR 运行文件

`cargo build` 会把 `assets/ocr` 里的模型复制到 `target/<profile>/Ocr`。
`onnxruntime.dll` 需要手动复制（安全软件会拦截构建脚本写 DLL）：

```sh
cp assets/ocr/onnxruntime.dll target/release/Ocr/
```

发布时 `Ocr` 目录要和 exe 放在一起。

新版 ConPTY（旧系统自带的会把 Claude Code 的画面重绘错乱）同样手动复制到 exe 旁边：

```
cp assets/conpty/{conpty.dll,OpenConsole.exe} target/release/
cp assets/conpty/LICENSE.txt target/release/ConPty-LICENSE.txt
```

## 安装 / 更新

```powershell
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install.ps1   # 默认装到 E:\SeedToolBox
```

脚本只替换程序文件，不动安装目录里的 `Data`。正在运行的工作台不会被关掉，下次打开时换成新版。

- `-Preview`：只列出会改的文件和是否需要退出程序。
- 安装前按内容核对文件并检查空间和占用，任何一项不过都不退出正在运行的程序。
- 脚本只请求主程序正常退出。录屏、传输、已连接的终端、未保存的修改等会让它拒绝；超时也只放弃安装。
  当前装着的版本还不支持这个请求时，需要在超时前从托盘菜单手动退出。
- 新版没有正常启动时自动换回原样。
- `-Rollback`：换回上次安装前的版本（副本在安装目录的 `.update`）。安装被中断后也用它。
- 工作台占用的 OCR 或 ConPTY 组件有变化时，需要先关闭工作台。

改安装脚本后运行 `scripts\test-install.ps1`，它在临时目录里用假程序演练。

## 开发与检查

需要 Windows、Rust 1.101（MSVC 工具链）、Visual Studio 生成工具和 Windows SDK（编译图标资源），以及 git。在仓库根运行：

```powershell
powershell -ExecutionPolicy Bypass -File scripts\check.ps1
```

它依次做格式检查、测试、Clippy、发布构建、安装脚本演练和空白字符检查。测试只用临时目录和假数据；`hosts` 测试会刷新系统 DNS 缓存。`.github/workflows/check.yml` 在 Windows 上跑同一脚本，只能手动触发。

### 默认忽略的测试

需要设备或人工配合，逐个运行，不要一次跑全部 `--ignored`。用 `cargo test 名称 -- --ignored`。

| 名称 | 需要 |
|---|---|
| `ocr_models` | OCR 模型和 `onnxruntime.dll`，环境变量 `SEEDTOOLBOX_OCR_SAMPLE` 指向一张带文字的 PNG |
| `records_window_with_system_sound` | 打开着的 SeedToolBox 窗口和声音输出设备 |
| `microphone_delivers_frames` | 麦克风 |
| `serve_for_ui` | 手动操作界面用的 SSH 服务，运行 20 分钟 |
| `stitches_a_scrolling_window` | 标题为 `stb-scroll-test` 的可滚动窗口（仓库里没有生成它的脚本），`STB_SHOT` 指定输出 |
| `real_lrzsz_both_ways` | 环境变量 `SEEDTOOLBOX_LRZSZ` 指向 lrzsz 目录 |
| `creation_cost` | 性能测量，单独进程运行，`STB_TOOLS` 指定工具数量 |

## 版本与发布

版本规则和内容见 `CHANGELOG.md`。提交信息用一句话写清用户能看到的变化。

发布包只包含 `scripts/install.ps1` 清单里的文件：主程序、`Ocr` 目录的模型和 DLL、ConPTY 两个文件和它的许可证。不包含 `Data`、日志、测试夹具和用户配置。`Ocr` 里的模型和 `onnxruntime.dll` 随附许可证和 `NOTICE.txt`。主程序链接的 Rust 依赖汇总在 `THIRD-PARTY-LICENSES.txt`，依赖有变动时运行 `scripts/licenses.ps1` 重新生成。

手工复制与安装脚本的区别：手工复制（见上面两节）只用于直接运行 `target` 里的构建；它不检查程序是否在运行、不校验内容，也没有回退。装到使用中的目录时用安装脚本，退回上一版用 `-Rollback`。
