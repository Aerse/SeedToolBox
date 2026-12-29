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
