# 圖示來源

下載日期：2026-11-23。`lucide/` 只放從官方下載的 SVG 與授權全文，內容和官方完全相同；`custom/` 放這個專案根據 Lucide 規格自己畫的圖示。圖集 PNG 是用 `tools/build-icon-atlas.py` 從這兩個資料夾的 SVG 產生的。

## Lucide

- **官方網站**：<https://lucide.dev>（授權頁 <https://lucide.dev/license>）
- **官方儲存庫**：<https://github.com/lucide-icons/lucide>
- **固定版本**：`1.77.0`（GitHub release，2026-11-20 發布），標籤指向提交 `742ea78395b4122e13fd46743caba5140f47fb66`
- **下載網址**：`https://raw.githubusercontent.com/lucide-icons/lucide/742ea78395b4122e13fd46743caba5140f47fb66/icons/<名稱>.svg`，授權是同一個提交的 `LICENSE`
- **授權全文**：`lucide/LICENSE`（3,208 位元組，SHA-256 `b495047bd93a9b06913511076f504daba17d5bbeb3e0650f3bb53a4220329c57`）。內容和 lucide.dev 授權頁相同（2026-11-23 核對）。

### 授權

- **ISC License**，「Copyright (c) 2026 Lucide Icons and Contributors」：可以使用、複製、修改、散布，條件是**所有副本都要附上著作權聲明和許可聲明**。
- **一部分圖示衍生自 Feather，另外適用 MIT License**（「Copyright (c) 2013-present Cole Bemis」），條件相同：要附上著作權聲明和許可聲明。LICENSE 列出的是舊名稱，Lucide 後來改名的圖示，用圖示資料裡的 `aliases`（舊名）對照。這次用到的圖示裡，屬於 Feather（MIT）的有 8 個：
  `chevron-down`、`chevron-right`、`minus`、`plus`、`square`、`x`、`face-slightly-smiling`（舊名 `smile`）、`trash`（舊名 `trash-2`，LICENSE 也列了 `trash`）。
- 其餘 30 個（含後來加的 `eye`、`eye-off`、`house`、`pin`、`pin-off`）是 Lucide 自己的圖示，只適用 ISC。
- 兩種授權的全文都在同一個 `LICENSE` 檔裡。程式散布時，把 `lucide/LICENSE` 一起附上（例如放進「關於」或第三方授權清單），兩種授權就都滿足了。
- 沒有用到品牌標誌類的圖示（儲存庫的 `BRAND_LOGOS_STATEMENT.md` 另有規定）。

### 介面項目對照表

對照表本身存在 `ui-icons.json`（`roles`：介面項目 → Lucide 名稱）。轉圖集的腳本讀這個檔，圖集的 `lucide-atlas.json` 也會帶一份，程式可以用介面項目的名稱查圖示。

| 位置 | 介面項目 | 角色名稱（`ui-icons.json`） | Lucide 圖示 | 授權 |
| --- | --- | --- | --- | --- |
| 頂列 | 左選單鈕 | `topbar.menu` | `menu` | ISC |
| 頂列 | 右側面板：開啟 | `topbar.panel.open` | `panel-right-open` | ISC |
| 頂列 | 右側面板：收起 | `topbar.panel.close` | `panel-right-close` | ISC |
| 頂列 | 最小化 | `topbar.minimize` | `minus` | MIT（Feather） |
| 頂列 | 最大化 | `topbar.maximize` | `square` | MIT（Feather） |
| 頂列 | 還原 | `topbar.restore` | `copy` | ISC |
| 頂列 | 關閉 | `topbar.close` | `x` | MIT（Feather） |
| 頂列 | 釘選（目前釘住，點了取消） | `topbar.pin_on` | `pin` | ISC |
| 頂列 | 未釘選（目前沒釘，點了釘住） | `topbar.pin_off` | `pin-off` | ISC |
| 頂列 | 重新建置並重新載入（開發用，有原始碼時才出現） | `topbar.reload` | `refresh-cw` | ISC |
| 左選單 | 工作資料夾（清單項目） | `sidebar.workspace` | `folder` | ISC |
| 左選單 | 開啟資料夾… | `sidebar.workspace.open` | `folder-open` | ISC |
| 左選單 | 新增工作資料夾 | `sidebar.workspace.new` | `folder-plus` | ISC |
| 左選單 | 儲存 | `sidebar.save` | `save` | ISC |
| 左選單 | 系統設定 | `sidebar.settings` | `settings` | ISC |
| 左選單 | 快捷鍵 | `sidebar.shortcuts` | `keyboard` | ISC |
| 左選單 | 重新整理清單 | `sidebar.refresh` | `refresh-cw` | ISC |
| 全部 | 展開箭頭：收合時（朝右） | `expander.collapsed` | `chevron-right` | MIT（Feather） |
| 全部 | 展開箭頭：展開時（朝下） | `expander.expanded` | `chevron-down` | MIT（Feather） |
| 卡片 | 語言 | `card.language` | `languages` | ISC |
| 卡片 | 畫質 | `card.quality` | `hd` | ISC |
| 卡片 | shader 風格 | `card.shader` | `palette` | ISC |
| 卡片 | 角色 | `card.character` | `user-round` | ISC |
| 卡片 | 臉部（iFacialMocap） | `card.face` | `scan-face` | ISC |
| 卡片 | 身體（webcam / VMC） | `card.body` | `webcam` | ISC |
| 卡片 | 表情快捷鍵 | `card.expression_hotkeys` | `keyboard-press`（**自製**，見下方「自製圖示」） | ISC（衍生自 Lucide） |
| 卡片 | 待機動作 | `card.idle_motion` | `person-standing` | ISC |
| 卡片 | 場景 | `card.scene` | `house` | ISC |
| 卡片 | 攝影機 | `card.camera` | `video` | ISC |
| 卡片 | 光 | `card.light` | `sun` | ISC |
| 卡片 | AI 加的功能 | `card.ai_feature` | `sparkles` | ISC |
| 編輯 | 復原（undo） | `edit.undo` | `undo-2` | ISC |
| 編輯 | 重做（redo） | `edit.redo` | `redo-2` | ISC |
| 3D 區 | 效能顯示 | `perf` | `gauge` | ISC |
| 通用 | 新增 | `action.add` | `plus` | MIT（Feather） |
| 通用 | 刪除 | `action.delete` | `trash` | MIT（Feather，舊名 trash-2） |
| 物件清單 | 顯示中（點了隱藏） | `outliner.visible` | `eye` | ISC |
| 物件清單 | 隱藏中（點了顯示） | `outliner.hidden` | `eye-off` | ISC |

挑選說明：

- 「最大化 / 還原」用 `square` / `copy`（兩個重疊的方框），和 Windows 標題列按鈕的樣子一致。想要四角箭頭的樣式，可以改成 `maximize-2` / `minimize-2`。
- 「左選單鈕」用 `menu`（三條線）；「右側面板鈕」依面板目前的狀態，在 `panel-right-open` 和 `panel-right-close` 之間切換。
- 「左選單」除了要求的三項，另外加了目前選單上已經有的「開啟資料夾」「新增工作資料夾」「儲存」「重新整理清單」（見 yugodo README 的左選單說明）。用不到的話，從 `ui-icons.json` 刪掉，重跑腳本即可。
- 「身體」用 `webcam`，因為 webcam 是主要來源；VMC 想另外標示的話，可以加 `radio-tower`。
- 「場景」原本用 `theater`（舞台與布幕），2026-11-23 依使用者要求換成 `house`（房子）。`lucide/theater.svg` 還留在資料夾裡，但已經不在圖集中。`house` 不在 LICENSE 的 Feather 清單裡，只適用 ISC。
- 卡片的「總開關」用 egui 自己畫的開關，不需要圖示。
- 「表情快捷鍵」原本用 `face-slightly-smiling`，後來依使用者要求，換成「一根手指按著一顆鍵帽」的自製圖示（Lucide 裡沒有現成的）。`lucide/face-slightly-smiling.svg` 還留在資料夾裡，但已經不在圖集中。

### 檔案清單

`lucide/` 底下共 38 個 SVG（合計 14,135 位元組）＋ `LICENSE`。`eye`、`eye-off` 是 2026-11-23 為物件清單加的，`house` 是同一天為場景卡片加的，`pin`、`pin-off` 是同一天為頂列的釘選鈕加的，來源與版本相同。全部是 24×24 的 viewBox、`stroke-width="2"`、圓頭圓角、`stroke="currentColor"`。只有 `palette` 有 4 個填滿的小圓點。

| 檔案 | 位元組 | SHA-256 |
| --- | ---: | --- |
| `chevron-down.svg` | 236 | `66ea878e72ed3488bb3b464c39dfdccee8d1f78e560dccea40e5e12da0e87e87` |
| `chevron-right.svg` | 237 | `2758143d7b2434e4aa7307dfd34405c87909ff4052f21b5f3f40d45224b4f19b` |
| `copy.svg` | 339 | `ea80e566c7a12628a447cb53179b19aea4f60b9143e2becd0d0f20bf260e5718` |
| `eye.svg` | 360 | `5bf90197dd7629cad64a2e48d1186a71559deb6121207d10e3dc5b19ebaffdcf` |
| `eye-off.svg` | 504 | `774bcd975c5de781a4ee778c76e5591bcdeb409955f7054847e7e6003da0a520` |
| `face-slightly-smiling.svg` | 334 | `0018f779245b089b700ad4a2ab99db4518f5c87c559af743fbbf9abc070f10d3` |
| `folder-open.svg` | 401 | `ee57452b40e71df310214091dd9da1941a397c83197b8ff8d7ae66dd4242578b` |
| `folder-plus.svg` | 389 | `76d62eb7796ce6c7e303c437464923de2d1ae19a5c8d010f8b36dfc1d6180890` |
| `folder.svg` | 342 | `f0d92b94b797a8ab7d4c4ae33c3236c47f64068351b4e14bdb5014ee42898a39` |
| `gauge.svg` | 278 | `d7710543a5085c5a61d0bbac1da8b89ef28e541b38ed739357991dff33d475b5` |
| `house.svg` | 383 | `28216c479005731ef5e382e7d8627eda2b129b019eb1f3d9de9f5915576d448e` |
| `hd.svg` | 440 | `0ea52f0276f4d11e3b0b49461a70e16663ca90c70c253a84e03a10d5b7e39405` |
| `keyboard.svg` | 461 | `f509925ca81964ed06251ad4702e989bb81a566ffc74d15c2226b4f07ded67be` |
| `languages.svg` | 362 | `ae9048feb2c7b19855da9a8f5414f68125573039777a89b9c253cceed5dc5075` |
| `menu.svg` | 279 | `af6491988ac1ba30dc5414f485bc48713e957e1edb0fbef4a0dd8691c3c21598` |
| `minus.svg` | 232 | `a0c743ab6dbf545d8a6e19ef3874f48ede686ce68d25e231bd81f540d97b1f19` |
| `palette.svg` | 571 | `8e7d3fde990cffd10469ba351f27c50202b057a9bb9af5626322e53fd3abc78c` |
| `panel-right-close.svg` | 313 | `48b9f4f84d55f99d6e4b7dc9e31937f687bc6aca223c003d7f3bd8bab6526c0b` |
| `panel-right-open.svg` | 315 | `7cea098473914c767e3a17561626df816a886de878cc943da79ae95bf726c9f0` |
| `person-standing.svg` | 323 | `02960f63be14df8543ec5dabf5250a47509c35f177eb90ef9c864aa7acc1161a` |
| `pin-off.svg` | 408 | `149a4fb01201562c05dd7eb53573090cd3a0ba5b111686c45e2df8c6cd04a3be` |
| `pin.svg` | 450 | `55e8e5e04bcb671179fc1dd589abf09cf6a1e71301ff14eb739419cfab6011e7` |
| `plus.svg` | 256 | `7f6af73bf1ff6c4bca3f18351c8d1bdec6749c0c2530c4de5da85d520c21df17` |
| `redo-2.svg` | 308 | `4cbd2cdebc70b6b7979c681ed3f313d9cbb102465dcf7d0d2d6a72c937b344bc` |
| `refresh-cw.svg` | 392 | `2e10dd403c85a24f163d59fc6151aa21147fe9402e1305dfc8979208caee8944` |
| `save.svg` | 417 | `ee9d56a7fec4b20dd6689546d41f68219ea8cbd67f99bd17a1bdaff5be6edb53` |
| `scan-face.svg` | 454 | `048cfc02382d4e19d20558f432da555bdcd0f738bcd8e56c261b4b4ec25cc491` |
| `settings.svg` | 586 | `0ae27fd0f81999229e3127ac96c5b32edfea448e291d509e76212b917551d66b` |
| `sparkles.svg` | 567 | `f5499f33f09d7158151e9bd2ec0faf79ff8fb57292f84fdd7286d96d0f0424d8` |
| `square.svg` | 261 | `bd979354f0ab184b95cecf03eedefe40c2dc65830ac6d7e60017b2b25a354acb` |
| `sun.svg` | 485 | `a3955c8b0425fcc5c9ba12d2bdd77fe53b2cd5dd05e7742a56f342e996fb2ef8` |
| `theater.svg` | 538 | `a63ad5f60a4da2d1ac49bccccbe39642614c91063ed5c0cec07e9a95486f8d9e` |
| `trash.svg` | 389 | `27299f69ad7c6272be64b1b8e2d48cbd6dcf0ef0d4f92827a1affa945c91700e` |
| `undo-2.svg` | 309 | `efad2edbbd2be6038cc23fd64df2d012fad5cc6460dfbf227cfa3d990e9e897f` |
| `user-round.svg` | 279 | `84870f26f3faf8da45da84174517519e81b9e8f00319c78954fcbb74f50038a1` |
| `video.svg` | 350 | `d4fb6587f282c1152b953fe9494cd8ccafdf1e9f44957fbb7fe8dc7af0457597` |
| `webcam.svg` | 327 | `343e4ec5b26ae60eaef54f3d7be7316335840357b0ed8b66cad3d24e0c0747d6` |
| `x.svg` | 260 | `4a9cdab38fbb96162e7dace28e33f4ca0e49d8963a6162abc3d4691b7d675117` |

## 自製圖示（`custom/`）

Lucide 1.77.0 裡沒有「手指按鍵盤按鍵」的圖示。查過的相近圖示：`pointer`（手指）、`mouse-pointer-click`、`square-mouse-pointer`、`keyboard`、`command`、`key-square`，都不是這個意思。所以照 Lucide 的設計規格自己畫：24×24 viewBox、`stroke-width` 2、圓頭圓角、不填色、`stroke="currentColor"`、點用 `h.01` 的短線表示。

- **根據**：手的造型改自 Lucide 的 `pointer`。從它取了食指的寬度（4）、圓弧指尖、彎起來的手指關節弧線，改成朝下、縮成單手的外形。鍵帽用 Lucide 一般的圓角矩形（`rx="2"`）；笑臉沿用 Lucide 表情類圖示的畫法（`h.01` 的點、圓弧的嘴）。
- **授權**：這三個檔案是 Lucide 的衍生作品，依 Lucide 的 ISC License 使用，散布時一樣附上 `lucide/LICENSE`。沒有用到 Feather（MIT）來源的圖示。
- **畫法**：座標是手寫的。第 2 版是把第 1 版的手繞指尖轉 35 度（只轉座標，線寬不變），所以三版的手是同一個造型。

| 檔案 | 造型 | 位元組 | SHA-256 |
| --- | --- | ---: | --- |
| `custom/keyboard-press.svg` | **第 1 版（目前使用）**：手指從上方直直按下鍵帽，左邊兩條按壓的短線 | 423 | `05eebe5cdfa95a7a0bc4b66a535e08cfdfd4fa940b6d8136a3a7b5d8f1569cd0` |
| `custom/keyboard-press-tilted.svg` | 第 2 版：手斜著按左下方較小的鍵帽，右邊兩條短線 | 515 | `0b17d2a537cc50073c4b9e81ea317f460dc110d39c58113357a858ff75e109e8` |
| `custom/keyboard-press-smile.svg` | 第 3 版：手指從上方按，鍵帽上有一個笑臉 | 464 | `0be790b12dad0d074fb671d5d01237f98fda28d31fab7b91d76e3594cb12edc2` |

三版的預覽圖（24／48／96 px，淺色與深色背景）已經傳給使用者挑選。選定後，把 `ui-icons.json` 的 `card.expression_hotkeys` 改成那一版的名稱，重跑 `python tools/build-icon-atlas.py`，再更新下表的雜湊即可。沒選上的版本可以刪掉。

### 產生的檔案（`tools/build-icon-atlas.py`）

| 檔案 | 位元組 | SHA-256 |
| --- | ---: | --- |
| `lucide-24@1x.png`（208×130，每格圖示 24 px） | 3,667 | `7f9537e23ba8793cf0475753f407f43de4e5bb84da75845ca989cadb749db849` |
| `lucide-24@2x.png`（416×260，每格圖示 48 px） | 8,859 | `ee6311b1be0621286d020f7ad6a5caf32a7072790ef60fccbba56d4496157724` |
| `lucide-atlas.json`（每張圖集裡各圖示的位置，以及角色對照表） | 6,008 | `48691bc73114acddf016d37fd8c7c709a450f04829a17d9fa8a55bd443ed68f9` |

圖集收的是 36 個 Lucide 圖示加上 1 個自製圖示（`keyboard-press`），共 37 個；圖集大小不變（每列 8 格、5 列，最多 40 個）。2026-11-23 場景圖示由 `theater` 換成 `house`；之後又加了 `pin`、`pin-off`。上表是最新的雜湊。

腳本的輸出是固定的：同樣的輸入每次產生完全相同的檔案，所以上面的雜湊可以用來確認圖集是不是最新的（`python tools/build-icon-atlas.py --check`）。

## 重新查核

```powershell
Get-FileHash assets\icons\lucide\LICENSE -Algorithm SHA256
python tools\build-icon-atlas.py --check
```
