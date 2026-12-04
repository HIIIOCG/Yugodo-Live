# 模型來源

下載日期：2026-11-23。四個模型都是 Google MediaPipe 的 BlazePose／手部模型，由 OpenCV 官方的 OpenCV Zoo 從 TFLite 轉成 ONNX（tf2onnx＋onnx-simplifier；人體偵測器經 PINTO0309 的 tflite2tensorflow 轉換）。只用 FP32 版本，沒有用 int8 量化版（OpenCV Zoo 說明 int8 版準確度會明顯下降）。

授權：每個模型資料夾都寫明「All files in this directory are licensed under Apache 2.0 License」，各資料夾的 `LICENSE` 就是 Apache License 2.0 全文，已一起下載放在旁邊。原始的 MediaPipe 模型在 Google 的模型卡上也標示 Apache 2.0（見 `prototype/research/body-tracking.md`）。

下載網址都固定在 Hugging Face 上 `opencv` 組織的儲存庫的某一次提交，之後上游更新不會改變這裡的檔案。

| 資料夾 | 檔案 | 用途 | 輸入 | 大小（位元組） | SHA-256 |
|---|---|---|---|---:|---|
| `person_detection_mediapipe` | `person_detection_mediapipe_2023mar.onnx` | 人體偵測（找人、給臀部中心與身體範圍） | 224×224 | 11,990,159 | `47fd5599d6fa17608f03e0eb0ae230baa6e597d7e8a2c8199fe00abea55a701f` |
| `pose_estimation_mediapipe` | `pose_estimation_mediapipe_2023mar.onnx` | 姿勢 landmark（BlazePose full，33 點＋世界座標） | 256×256 | 5,557,238 | `9d89c599319a18fb7d2e28451a883476164543182bafca5f09eb2cf767ed2f3f` |
| `palm_detection_mediapipe` | `palm_detection_mediapipe_2023feb.onnx` | 手掌偵測 | 192×192 | 3,905,734 | `78ff51c38496b7fc8b8ebdb6cc8c1abb02fa6c38427c6848254cdaba57fcce7c` |
| `handpose_estimation_mediapipe` | `handpose_estimation_mediapipe_2023feb.onnx` | 手部 landmark（21 點＋世界座標） | 224×224 | 4,099,621 | `db0898ae717b76b075d9bf563af315b29562e11f8df5027a1ef07b02bef6d81c` |

## 各檔案的出處

- 人體偵測：<https://huggingface.co/opencv/person_detection_mediapipe>，提交 `531b6da87204aa40aa5cc680b4d032dd09b5055e`
  - <https://huggingface.co/opencv/person_detection_mediapipe/resolve/531b6da87204aa40aa5cc680b4d032dd09b5055e/person_detection_mediapipe_2023mar.onnx>
- 姿勢 landmark：<https://huggingface.co/opencv/pose_estimation_mediapipe>，提交 `8cd55743af63a8578effaf144a68cb58f6450fe9`
  - <https://huggingface.co/opencv/pose_estimation_mediapipe/resolve/8cd55743af63a8578effaf144a68cb58f6450fe9/pose_estimation_mediapipe_2023mar.onnx>
- 手掌偵測：<https://huggingface.co/opencv/palm_detection_mediapipe>，提交 `233e619dcea1759bf6de707b9b904fe30881ea55`
  - <https://huggingface.co/opencv/palm_detection_mediapipe/resolve/233e619dcea1759bf6de707b9b904fe30881ea55/palm_detection_mediapipe_2023feb.onnx>
- 手部 landmark：<https://huggingface.co/opencv/handpose_estimation_mediapipe>，提交 `4b2a0b446e5cf2f11fb6b2c7251091c035d2c1f7`
  - <https://huggingface.co/opencv/handpose_estimation_mediapipe/resolve/4b2a0b446e5cf2f11fb6b2c7251091c035d2c1f7/handpose_estimation_mediapipe_2023feb.onnx>

`LICENSE` 檔取自同一個提交（`.../resolve/<提交>/LICENSE`）。人體偵測與手掌偵測的 `LICENSE` 比另外兩個多一個位元組（結尾換行不同），內容都是 Apache License 2.0。

## 前後處理的參考

前處理（裁切、旋轉、正規化）與後處理（anchor 解碼、座標反投影）參考同一批儲存庫裡的 `mp_persondet.py`、`mp_pose.py`、`mp_palmdet.py`、`mp_handpose.py`（同為 Apache 2.0），在 `src/` 裡用 Rust 重寫；anchor 用 MediaPipe 的 SSD anchor 規則產生，數量與這些檔案內建的表一致（人體 2254 個、手掌 2016 個）。

## 散布注意

這些檔案將來放進安裝檔時，要一併附上 Apache License 2.0 全文，並註明「由 OpenCV Zoo 自 Google MediaPipe 模型轉換」。
