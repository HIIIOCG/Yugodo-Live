# 捕捉預覽的灰臉

VMCFacial 的 `VMCFacial/Stages/FaceStage.swift`、`FaceRig.swift` 和 `FaceBlend.swift` 使用 ARKit 即時建立中性臉與形變網格。桌面版沿用灰色皮膚、光源方向、眼眶與嘴部開口、眉毛輪廓與單眉位移公式。授權見 [LICENSE-VMCFacial](LICENSE-VMCFacial)。

內建的 `vmcfacial-face.json` 由實機上的 VMCFacial `3b6473e` 工作階段匯出。中性皮膚含 1220 個頂點、2304 個三角形，以及 52 組形變。檔案 SHA-256 為 `583f8875a268a26c3bfacee7c6b9d4adbed838b850916ab8dbf3e5eab5aad38c`。內容由 ARFaceGeometry 用固定表情值產生，不含使用者的臉部取樣。

原版臉模透過[實機匯出工具](../../tools/face-export/README.md)取得。桌面可從 `YUGODO_FACE_RIG` 或建置時附帶的 JSON 載入，以同一段訊號驅動原版網格、牙齒、眉毛等幾何。展開預覽參數會顯示載入了哪一種臉模。張嘴、單眼閉合與抬眉已和 iPhone 上的 FaceStage 對照。桌面 CPU 繪製的明暗與反光仍有差異。[實機對照記錄](../../../../docs/LOG/2026-12-10_face-recorder.md)

未載入匯出檔時使用的通用測試網格取自 [MediaPipe v0.10.21 的 canonical_face_model.obj](https://github.com/google-ai-edge/mediapipe/blob/v0.10.21/mediapipe/modules/face_geometry/data/canonical_face_model.obj)，保留原始檔，授權見 [LICENSE-MediaPipe](LICENSE-MediaPipe)。Yugodo 在記憶體內套用對應表情形變、眼球與頭部旋轉。兩個介面都使用相同的 Rust 繪製程式。
