# 外部檔案來源

模型檔的來源、授權與雜湊見 [`models/SOURCES.md`](models/SOURCES.md)。這份記錄 ONNX Runtime 原生程式庫。

## ONNX Runtime 1.32.0（Windows x64）

使用者於 2026-11-23 同意下載（方案 A：PyPI 官方套件，只取出 DLL，不安裝、不執行任何 Python 程式）。

- **發行者**：Microsoft Corporation（PyPI 套件 `onnxruntime`，作者欄位 Microsoft Corporation）
- **授權**：MIT License。全文在套件內的 `onnxruntime/LICENSE`（第三方元件聲明在 `onnxruntime/ThirdPartyNotices.txt`），兩者都已和 DLL 一起解到 `runtime/`。
- **下載的檔案**：`onnxruntime-1.32.0-cp313-cp313-win_amd64.whl`，16,697,937 位元組
  - 網址：<https://files.pythonhosted.org/packages/6f/ee/a776ccc71ba54de3739c20c7c815d9695c55db1d08e2b3c621452676c23f/onnxruntime-1.32.0-cp313-cp313-win_amd64.whl>
  - 套件頁：<https://pypi.org/project/onnxruntime/1.32.0/>
  - SHA-256：`c7f9aa98036ba2a47aa041a4a8c6d0a1f7bfe1bde44c131dcd15ce334f2f148d`，**與 PyPI 公布的雜湊相同**
  - wheel 本身放在暫存資料夾，沒有放進 repo。
- **解出的檔案**（放在 `runtime/`，已被 `prototype/body/.gitignore` 排除，不會進 git）：

| 檔案 | 大小（位元組） | SHA-256 | Authenticode 簽章 |
|---|---:|---|---|
| `onnxruntime.dll` | 22,668,600 | `bf0927ca8efb68ad67f6cad3851641dc78e21a687a3fd959ae262d3252e9fa0a` | 有效，CN=Microsoft Corporation |
| `onnxruntime_providers_shared.dll` | 21,816 | `6c57a836b38809646713eb2533f2fdb1e271e06e61a9a575654814d97f16f4ca` | 有效，CN=Microsoft Corporation |
| `LICENSE` | 1,094 | `c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674` | （文字檔，無簽章） |
| `ThirdPartyNotices.txt` | 341,120 | `bf8073fd6a112ac2a656bb60799652127e881689e51d37ad20df446cd5188b2d` | （文字檔，無簽章） |
| `Privacy.md` | 6,635 | `8c26e1fc8581d9553e475250fe014e3d1e5ea4ae9f1cb084a068ff8601703dc9` | （文字檔，無簽章） |

簽章用 PowerShell 的 `Get-AuthenticodeSignature` 檢查：兩個 DLL 的狀態都是 `Valid`，簽署者 `CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US`，憑證指紋 `AB172913A2960A224809EE8A0C371CD47A079B72`，時間戳記由 Microsoft Time-Stamp Service 簽署。

`Privacy.md` 是套件附帶的說明：Windows 版 ONNX Runtime 內建可停用的遙測（telemetry）機制，細節見該檔。

### 重新取得

`runtime/` 不進 git，換一台電腦要重新取得：照上面的網址下載同一個 wheel、確認 SHA-256 一致，再用 zip 工具只解出上表的檔案到 `runtime/`，並再次確認兩個 DLL 的簽章是 Microsoft 的有效簽章。也可以把 `ORT_DYLIB_PATH` 環境變數指向已有的 `onnxruntime.dll`。

### 為什麼不是其他來源

- GitHub 上的 `microsoft/onnxruntime` 發布頁從這台電腦連不到（HTTP 404），所以改用 Microsoft 在 PyPI 的官方套件。
- `ort` crate 預設的 `download-binaries` 會在建置時從 pyke 的伺服器下載它自己編的版本；這裡刻意關掉，改用 `load-dynamic`（建置時不下載任何原生程式）。
- NuGet 的 `Microsoft.ML.OnnxRuntime` 1.32.0 也是官方來源，但有 184 MB（含所有平台）。
