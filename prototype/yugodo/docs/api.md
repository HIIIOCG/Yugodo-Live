# yugodo：HTTP 介面（API 參考）

從 [README](../README.md) 拆出來的一部分；其他主題見 README 的「文件地圖」。

## HTTP 介面

讀取用 `GET`。

| 路徑 | 用途 |
| --- | --- |
| `/` | 檢視網頁（內嵌在執行檔裡，不載入任何外部資源） |
| `/api/models` | 模型清單：名稱、標題、VRM 版本、作者、授權、檔案大小、站著的身高（`height`，公尺；從檔案裡每個網格的範圍算，不用把模型載進來），以及使用中的顯示卡 |
| `/api/model?name=` | 單一模型的完整資料，內容和 `info` 指令相同 |
| `/api/render.png?name=&preset=&yaw=&pitch=&dist=&w=&h=&bg=&light_az=&light_el=` | 繪製結果（PNG）。`w`、`h` 會被限制在 64 到 2048 之間，預設 768；光的角度沒給就用預設 |

`name` 是模型在 `models` 資料夾裡的相對路徑，例如 `cool-banana/24_CoolBanana.vrm`。回應的 `Server-Timing` 標頭帶有繪製和 PNG 編碼各花了幾毫秒。出錯時回傳 `{"error": "..."}`，錯誤訊息是英文。

### 控制視窗

用 `window` 啟動時多出這幾個路徑。這是給 AI 工具用的：使用者用說的，AI 用這些指令換角色、調鏡頭，再把視窗的畫面抓回來確認。

| 方法與路徑 | 用途 |
| --- | --- |
| `GET /api/window` | 視窗的狀態：程式的 `pid` 和控制埠 `port`（多開時用來分辨是哪一個）、是哪一份 Yugodo（`version`、`channel`、`commit`、`branch`、`label`，見「版本和管道」）、顯示中的模型、大小、3D 區域（`viewport`）、每秒張數、視角、光、介面狀態（`ui`）、可復原／重做的步數、效能數字（`perf`）、最近的錯誤 |
| `GET /api/window/frame.png` | 3D 區域現在顯示的畫面（PNG，和 3D 區域一樣大），**不含介面** |
| `GET /api/window/perf` | 效能顯示的數字 |
| `GET /api/window/measure` | 量測表（`src/measure.rs`）：舞台現在的樣子寫成數字，讓 AI 拿數字對照使用者要的，不用靠看小圖判斷。回 `characters`（每個角色的姿勢、坐或站在什麼上面、兩手拿什麼和碰到什麼、景別、頭在畫面的位置、被什麼擋住、身上的亮度、冷暖和彩度，跟上次比變亮變暗、變暖變冷、顏色變成幾倍）、`things`（每個功能包物件的大小、位置、放在什麼上面、離角色多遠、入鏡和被擋的比例）、`camera`、`light`（從角色的哪一側、仰角）、`picture`（亮度 0–1、冷暖＝紅減藍、彩度、對比，跟同一個呼叫者上次量的時候比有多少畫面變了；畫面每一格都沒動、每個角色也都沒變時才說 `nothing visible changed`）、`flags`（問題）和 `table`（同樣內容的幾行字，問題在最後、以 `!` 開頭）。`things=all`（預設）每個物件一行、`things=<功能 id>` 只列那一包、`things=names` 只列名字；`brief=1` 只回 `table`；`check=1` 把快速版動作驗證找到的穿模和懸空也列進問題，上次量的時候就有的會註明。門檻和來源見 `docs/research/2026-12-08_measure-thresholds.md` |
| `GET /api/window/stage` | 舞台卡：AI 動手前要知道的事，一次讀完（`card`，一行一件）。第一行是單位和方向的約定（公尺、+Y 朝上、角色 yaw 0 面向 +Z 也就是預設鏡頭、角色自己的左邊是畫面右邊、畫面 x 由左到右 y 由上到下）；接著是量測表（同 `measure?brief=1&things=names&check=1`）、最近的錯誤（有的話，`!` 開頭）、可以載入的角色（名稱、標題、身高、已經在台上的是第幾行）和場景檔，最後是每個節點現在的值（同 `find` 不帶 `q`）。角色超過 30 個只列前 30 個 |
| `GET /api/window/find?q=&limit=` | 找參數（`src/tree.rs`）：`q` 是一個詞或使用者的整句話，中英文都行（`shadow`、`背景`、`燈光暖一點`）。回 `found`，最對得上的在前，一行一個：`<節點 id>.<參數> = 現在的值 (範圍或選項) 名稱 — 往上調會怎樣`。方向都是在視窗上量過才寫的（數字在 `docs/research/2026-12-08_param-effects.md`）。預設回 8 行，`limit` 最多 30；不帶 `q` 回每個節點和它現在的值 |
| `POST /api/window/set` | 一次設多個值，算一步復原：body 是 `{"<節點 id>.<參數>": 值, …}`，例如 `{"display/quality.saturation": 1.2, "character/0/model.yaw": 30}`。回 `set`，一行一個存進去的值；數字超出範圍會收進範圍並在那一行寫明。有一個路徑或值不對就整批不做，錯誤訊息列出最接近的路徑 |
| `GET /api/window/motion-check` | 動作驗證：每個角色的整段動作（坐姿、來回動作、搖擺、每個旋鈕兩端、走動的每個站點）用骨架的複製品在背景逐一擺出來，對功能包零件的真實網格量穿模和支撐。`ok: true` 是交件條件；`row=N`、`quick=1`、`all=1`。說明見 `features/README.md` 的「穿模：每次都要自己檢查」（`src/motion_check.rs`、`src/clip_check.rs`） |
| `POST /api/window/motion-fit?row=N` | 只動角色把它修到過關：腰的位置和姿勢裡的角度、站點的位置，並算出旋鈕的安全範圍；`apply=1` 把姿勢和站點寫回功能包（一步可復原），再加 `ranges=1` 連旋鈕範圍也寫，`budget_s` 搜尋時間上限。家具不動。管坐高的旋鈕可以調到原本的範圍外（最多 15 cm），範圍跟著搬：坐多高是身材和座面決定的，換了角色原本的範圍就不適用。`merge=1` 把寫回的改動併進同一個 AI 的上一步（復原時一起回去），`brief=1` 只回調了什麼（`moved`）和還剩什麼（`left`、`next`）。送功能包（`POST /api/window/feature`）時視窗已經自動做一次 |
| `GET /api/window/motion-scenario?row=N&state=…` | 一個狀態匯出成情境：角色照那個狀態擺好＋周圍零件的 binary glTF（`part=glb`）、分析要用的資料（`part=meta`）、這個角色有哪些狀態（`part=states`）。給 `tools/motion-demo/` 做 Blender 示範檔 |
| `GET /api/window/clipping` | 只量畫面上這一格的穿模（角色現在在哪就量哪）；`frames=N&every_ms=M` 連量幾格取最深的，`all=1` 連壓陷也列。看即時追蹤、走路途中用；交件看 `motion-check` |
| `GET /api/window/texture-stream`、`POST` | 程式材質貼圖的自動大小（texture streaming，像 Unreal）：GPU 離屏畫 1/4 大的回饋圖，量每種材質要多大的貼圖才 1 texel/px，視窗照記憶體預算自動換。GET 回狀態與上次報告（`materials` 每種材質的像素、需要的大小、目前／要的／給的大小、糊的像素），`measure=1` 只量不改；POST `auto=1\|0`、`budget_mb=N`（預設 768）、`reset=1`（回到固定規則）、`apply=1`（量並套用）。說明見 `features/README.md`「貼圖密度」（`src/texture_stream.rs`） |
| `GET /api/window/output`、`POST` | 畫面輸出給直播軟體（`src/output.rs`、`src/spout.rs`）：`spout=1` 用 Spout2 送出名為 `Yugodo` 的畫面（不含介面、可透明），OBS 的 Spout2 外掛等收得到。`width`／`height`（預設 1920×1080）固定：輸出開著時視窗場景就畫這個大小，3D 區保持比例；`fps`（預設 60，最多這麼多）；`transparent=1` 沒畫到的地方 alpha 0；也接受 JSON merge patch body。GET 回 `spout_name`、`frames_sent`、`fps_measured`、`error`。虛擬攝影機還沒做（`virtual_camera=1` 回 409），見 `docs/LOG/2026-12-03_virtual-cam-spout.md`。收端測試：`cargo run --release --example spout_receive -- Yugodo out.png` |
| `GET /api/window/frames` | 最近 1200 張畫面：時間、與上一張的間隔、視窗位置大小、透明模式的角色中心、視角、是否在拖、是否改了大小 |
| `GET /api/window/settings` | 卡片面板上的全部設定（JSON） |
| `POST /api/window/reload` | 重新建置，成功後換成新版本的視窗（同重新載入鈕；見「重新載入」） |
| `POST /api/window/settings` | 用 JSON merge patch 改設定，例如 `{"camera":{"yaw":30}}`；會檢查，錯了整個拒絕 |
| `GET /api/window/nodes` | 每張卡片的節點與參數描述 |
| `POST /api/window/node?id=&param=` | 改一個節點參數，body 是 JSON 值 |
| `POST /api/window/card` | 新增或替換一張 AI 卡片（JSON body） |
| `POST /api/window/card/remove?id=` | 移除一張 AI 卡片 |
| `POST /api/window/feature` | 新增或替換一個功能包（JSON body）：用形狀拼的物件、蓋過動作的姿勢、旋鈕卡片。回應附 `motion_check`；沒過關的角色會先自動調到合身（只動角色，和這包同一步復原，`motion_check.fitted` 列出調了什麼），`fit=0` 不調、`check=0` 不驗。格式與做法見 [features/README.md](../features/README.md)，範例 `features/gaming-chair.json`；`GET /api/window` 的 `features` 回報每個物件的位置、轉角與套了姿勢的角色 |
| `POST /api/mesh` | 只建不放，量一份 `shape: "mesh"` 的建模食譜（JSON body：食譜，或帶 `mesh` 的零件）：`size_m`、`min`/`max`/`center`、`vertices`/`faces`/`triangles`、`closed`（有沒有破洞、翻面）、`volume_m3`、`area_m2`、`tags`（每個標籤的面數、面積、朝向、中心）、`steps`、`problems`；食譜錯了回 400 並說哪一步。不需要視窗。寫法見 [features/README.md](../features/README.md) 的「自己建模」 |
| `POST /api/window/feature/remove?id=` | 移除一個功能包和它的卡片 |
| `POST /api/window/undo`、`POST /api/window/redo` | 復原、重做 |
| `GET /api/window/history` | 復原紀錄：每一步的說明、來源（panel、mouse、keyboard、ai、workspace）、改了哪些節點參數；AI 帶 `X-Agent` 做的步驟多一個 `author`（見「是哪個 AI 在改」） |
| `POST /api/agents/join`、`POST /api/agents/leave`、`GET /api/agents` | AI 登記身分、離開、列出（見「是哪個 AI 在改」） |
| `POST /api/window/overlay?mode=off\|brief\|detailed` | 效能顯示 |
| `POST /api/window/tutorial?on=1\|0&step=N&lang=en\|zh-TW` | 教學（`src/tutorial.rs`）：3D 區下方的卡片一步一步帶 3D 視窗、專案資料夾、釘選和透明模式，共 8 步；能偵測的步驟（拖曳、滾輪、連按兩下、打開選單、釘選）做到會打勾。左選單「Tutorial」也能開。語言預設用安裝時的語言（安裝程式寫在 preferences.json 旁的 `install-language.txt`），沒有就用介面語言；卡片上能切換，不改介面語言。進入透明模式時教學結束。狀態 `ui.tutorial`（`step` 從 0 起、`steps`、`language`、`done`）、`ui.install_language` |
| `POST /api/window/model/import?path=&row=` | 把一個 `.vrm`（完整路徑）複製到工作資料夾的角色資料夾，放到第 `row` 行（等於行數時新增一行） |
| `GET /api/window/objects?row=`、`POST /api/window/objects?row=&key=&visible=1\|0` | 角色的物件清單；顯示或隱藏一個物件 |
| `POST /api/window/workspace?name=` | 切到左選單清單裡的工作資料夾（名稱或路徑）；不會開系統視窗 |
| `POST /api/window/input` | 測試用輸入（見「測試」） |
| `POST /api/window/animation?run=1\|0` | 角色的動作繼續／定住 |
| `POST /api/window/model?name=` | 換模型，視角回到預設 |
| `POST /api/window/view?preset=&yaw=&pitch=&dist=&panx=&pany=&panz=&reset=` | 改視角，只改有給的項目；`reset=1` 先回到預設再套用其餘項目 |
| `POST /api/window/view?fixed=1&eye=x,y,z&target=x,y,z&fov=` | 固定鏡頭：釘在世界座標（公尺）、不跟角色，`fov` 是垂直視野（度，5 到 120，沒給是 30）；`preset=fixed` 等於 `fixed=1`。只給 `fixed=1` 是把鏡頭凍結在現在的位置；`fixed=0` 回到跟隨。回答裡的 `view` 有確切的 `eye`／`target`／`fov`（見「固定鏡頭與視角書籤」） |
| `POST /api/window/view?save=<名稱>`、`?recall=<名稱>`、`?forget=<名稱>` | 視角書籤：把現在的鏡頭存成這個名字、切到存好的視角（變成固定鏡頭）、刪掉。可以和上面的參數一起給（先改視角，再 `recall`、`save`、`forget`）。沒有這個名字回 404 |
| `POST /api/window/light?az=&el=&warmth=&brightness=&reset=` | 改光，只改有給的項目。`az`、`el` 是主光的方向（度）；`warmth` −1 到 +1（0 是中性，正的偏暖、負的偏冷，存成畫面的色溫 `display/quality.wb_temperature`）；`brightness` 是曝光的級數（0 是正常，正的變亮，同時寫 `exposure_ev` 和 `exposure_compensation`，台上只有角色或有家具都有效）。一次給的幾項算一步復原；`reset=1` 先把方向、冷暖、亮度都回到預設 |
| `POST /api/window/vsync?on=1\|0` | 開關垂直同步 |
| `POST /api/window/crowd?count=&model=&springs=1\|0&near=&layout=grid\|city` | `layout=city`：人群變成房間後窗外的城市街景（分區照 `target/city-layout.md`、活動照 `target/city-plan.md`），每個人做自己的事：對面人行道兩個方向走（有人邊走邊滑手機、提購物袋、提公事包、兩人並肩聊天、外送抱箱子、慢跑）、在斑馬線兩端等，行人綠燈才過（60 秒週期，35–55 秒；`crowd::pedestrian_green(time)` 給交通號誌對齊）、等公車（對面站牌站著等）、發傳單（手往路人伸）、三四人圍一圈聊天比手勢、咖啡座坐著喝咖啡、小吃攤老闆和排隊的人、手搖飲排隊、廣場長椅看書吃便當、街頭藝人彈吉他和圍觀拍手、小孩繞圈跑（縮小 0.65）、掃地、拍照自拍、走進便利商店再提袋子出來。手上的小東西（手機、杯子、袋子、書、便當、傳單、掃把、吉他、箱子）是另一個 instanced 模型，每格跟著手骨（或胸口）位置。誰做什麼由編號決定，同樣人數每次都一樣；窗外三公尺內不站人：近側人行道（窗前）留空，沒有人的位置比 z = −4.6 更靠近房間（牆外面是 −1.52），讓從後窗照進來的陽光和街景不被擋住；走路、聊天、發傳單、等公車都在對面人行道和廣場，過馬路的人在近側只沿著路緣走開、綠燈前回來等；人群不投影子（角色陰影圖只涵蓋房間，以前只有房間附近的人有影子、在街上變成黑塊），走到馬路上的只有綠燈時的過馬路的人。建議 600 人：`POST /api/window/crowd?count=600&model=shapell-vrm1/shapell.vrm&springs=1&layout=city`，姿勢約 2.5–3.5 ms（23 執行緒）。不給 `layout` 或 `layout=grid` 是下面的壓力測試。姿勢執行緒在 Windows 用高於一般的優先權，同時有 cargo 編譯佔滿 CPU 時才不會整格等到幾百毫秒 |
| `POST /api/window/crowd?...&models=a.vrm,b.vrm&weights=3,1,n2`（或 `models=all`） | 混合人群：每個模型一批 instanced，誰用哪個模型由編號和比重決定（同樣的請求每次一樣）；`weights` 是相對比重，`n2` 表示剛好 2 個人（吉祥物用）。`models=all`（同 `auto`）掃 `models/` 和下一層資料夾 底下所有 `.vrm`（不含 `models/private/`），名字有 banana／mascot 的只放 2 個。不管單一或多個模型，每個人都有自己的髮色（黑、深棕、棕、深金、少數染色）和衣服、褲子／外套、鞋子的顏色（自然低彩度的色票，約一成保留原色），材質照名字分類（Hair／Tops、cloth／Bottoms、blazer、jacket／Shoes），臉、眼睛、皮膚（Face、Eye、Skin、Body）絕不染；顏色放在每人骨架矩陣的最後一格，著色器（`shader.wgsl` 的 `crowd_tint`）照材質平均亮度換色、保留原本貼圖的明暗。身高 0.92–1.06 倍、肩寬 0.94–1.06 倍。狀態 `GET /api/window` 的 `crowd.models` 列出每個模型幾個人。建議：`POST /api/window/crowd?count=600&springs=1&layout=city&models=vroid-hairsample-female/HairSample_Female.vrm,shapell-vrm1/shapell.vrm,cool-banana/24_CoolBanana.vrm&weights=1,1,n2` |
| `POST /api/window/crowd?count=&model=&springs=1\|0&near=`（`layout=grid`） | 壓力測試：在角色後方 `near` 公尺（預設 1.5）以外放 `count` 個（0 移除，最多 5000）同一個模型的人群，約三分之一繞圈走、四分之一揮手、其餘跳舞；`model` 預設角色 1 的模型，`springs` 預設開（每個人的頭髮衣服都飄）；繞圈走的人整圈都在 `near` 後面 0.4 公尺以外，所以 `near` 放在牆的位置，人群不會穿進牆裡。instanced 一次畫完，動作用 CPU 核心數 −1 個執行緒算；透明模式不畫、動作定住時一起定住；不進復原紀錄、不存檔。狀態在 `GET /api/window` 的 `crowd`（含 `pose_ms`）。程式在 `src/crowd.rs` 的 `Crowd::behind` |
| `POST /api/window/traffic?on=1\|0&density=&riders=1\|0&model=` | 窗外馬路車流（位置照 `target/city-layout.md`）：L1／L4 機車道（機車、後座乘客、外送箱、共享單車），L2／L3 汽車道（汽車、休旅車、黃色計程車、綠白公車）。`density` 0–3，預設 1 約 61 台（機車 34、外送 6、單車 4、汽車 12、計程車 4、公車 1）。會跟車、紅燈停在停止線（汽車 x -5.5／6.5，機車停到停等區前緣 x -2.5／3.5，紅燈時鑽進停等區、綠燈一起走）；公車每 120 s 一班，停 L2 路邊（車頭 x 11.5，後門對著候車亭）10 s；計程車每 120 s 在 L3 外側 x -8 停 6 s 下客。號誌週期 60 s：0–30 車綠、30–33 黃、33–35 全紅、35–51 行人綠、51–55 行人閃、55–60 全紅，號誌燈片畫在 CityStreet 的燈頭鏡片上。`riders` 預設開：機車／單車騎士用 `model`（預設人群的模型，沒有人群就角色 1；載不到就用方塊小人）擺坐姿並戴安全帽，汽車與公車裡畫頭和肩膀；`riders=0` 不畫任何人（給人群自己坐上 `Traffic::seats()`）。`on=0` 移除。不進復原紀錄、不存檔、透明模式不畫、動作定住時一起定住。狀態在 `GET /api/window` 的 `traffic`（車數、`light`、`pedestrian`、`cycle_s`、`update_ms`、`draws`）。程式在 `src/traffic.rs`；行人號誌給人群讀：`render::traffic::pedestrian_green(t)`／`pedestrian_flashing(t)`（`t` 是視窗開啟後的秒數，跟人群同一個時鐘） |
| `POST /api/window/pet?on=1\|0&kind=cat&seed=` | 房間裡的寵物貓：灰褐色魚骨紋虎斑貓（身長約 46 cm、尾巴 30 cm、肩高 25 cm），整隻在程式裡生成（`src/pet.rs`，不用模型檔）：身體是**一整張連續的皮**（沿骨架的圓錐台和橢球用平滑聯集接成隱式曲面，再切成網格，法線取曲面的梯度）——胸廓、收腰、骨盆，大腿肌和屁股、腹側連成一片（膝到腹側有皮褶），後腿是膝朝前、跗朝後、長蹠骨、用腳趾站的折線，前腿有肩胛、肘貼胸、腕、腳掌和四趾，脖子併進肩膀，頭有臉頰、口鼻、鬍鬚墊、眉骨、挖出來的耳窩和眼窩；只有眼球（光滑）和鬍鬚是另外的小零件。約 9.8 萬個三角形、14.1 萬個頂點（格子 3 mm）。條紋（繞身體的細魚骨紋、腿和尾巴的環紋、背線、額頭 M、臉頰線、淺色肚子下巴腳掌、粉紅耳內和鼻子）畫在程式生成的貼圖上（每個四邊形自己一小塊像素，沒有 UV 接縫）。45 根骨頭蒙皮（脊椎 4＋胸、頸 2、頭、下顎、耳、上眼瞼、眼球、鬍鬚墊、尾 8、前腿各 5、後腿各 4），權重在皮上擴散過，大腿和屁股動起來是一整塊。每格算姿勢：走路是四拍側對順序（左後→左前→右後→右前，各差四分之一步，每隻腳 63 % 時間撐地，三腳、兩腳輪流支撐，0.42 m/s 時步幅 0.29 m、後腳踩在前腳印附近），快的時候小跑（1 m/s，對角兩腳同時，2.5 步/秒）；相位照走過的距離前進所以腳不滑（測試量到 0.00 mm），腳跟在離地前捲起；骨盆和肩輪流轉、脊椎側彎、肩胛輪流頂高、頭保持穩定、尾巴一節跟一節擺；轉彎時脊椎往彎內彎、轉身時小碎步；會站著東張西望、坐下（尾巴繞到腳邊）、舔腳掌抹臉、伸懶腰、趴成麵包、側躺、到貓窩捲起來睡（功能包裡名字有 cat／pet 而且物件 id 有 bed 的物件；沒有就睡在 (2.6, 0.1) 附近地上）、繞著角色的腳蹭、坐到主角旁邊看她；會眨眼（偶爾慢眨）、抖耳朵。用 `src/roam.rs` 的房間地板格和 A* 找路：避開家具（功能包物件離地 0.06–1.3 m 的部分）、角色的腳、牆，盡量不走主角和鏡頭之間那一條。`seed` 決定它做什麼（同一個 seed 同一隻貓），預設 1。`on=0` 移除。不進復原紀錄、不存檔（重開視窗要再送一次）、透明模式不畫、動作定住時一起定住；每格不到 0.01 ms。狀態在 `GET /api/window` 的 `pet`（`act`：stand／sit／groom／stretch／loaf／side／sleep／rub，`mode`：resting／getting_up／walking／trotting／rubbing，`pos`、`yaw_deg`、`speed`、`goal`、`left_s`、`bed`、`update_ms`） |

- 會改變視窗的路徑只接受 `POST`，連結或圖片標籤觸發不了；讀取的路徑只接受 `GET`（`/api/window/settings` 兩種都有）。帶 body 的路徑只收 `Content-Type: application/json`，最大 256 KB。
- `frame.png` 不含介面：它是 3D 區域本身。視窗剛畫完、之後設定沒變時，直接讀回視窗那一張的畫布，所以和螢幕上的 3D 區域逐點相同；設定剛變過（例如同一批指令先改視角）就用同樣的設定重畫一次。
- `panx`、`pany`、`panz` 是鏡頭注視點在世界座標的位移，單位公尺，最多移開模型半徑的 3 倍。
- 指令在下一張畫面開始時套用，所以送出後最多晚一張畫面（約 17 毫秒）才生效。
- `/api/window` 的時間欄位：`frame_ms` 是兩張畫面的間隔，`acquire_ms` 是等螢幕的時間，`cpu_ms` 是這支程式準備並送出一張畫面的時間，`present_ms` 是把畫面交給螢幕的時間。
- 沒有視窗（用 `serve` 啟動）時，`GET /api/window` 回 `{"open":false, ...}`（也帶 `version`、`channel`、`label` 等身分欄位），其他幾個回 409。視窗縮到最小時，抓畫面也回 409。

```powershell
# 4191 是正式版的埠；從 repo 建置的開發版是 4250（見「版本和管道」）
Invoke-RestMethod -Uri http://127.0.0.1:4191/api/window
Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:4191/api/window/model?name=shapell-vrm1/shapell.vrm"
Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:4191/api/window/view?preset=face&yaw=20"
Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:4191/api/window/light?az=-60&el=30"
Invoke-WebRequest -Uri http://127.0.0.1:4191/api/window/frame.png -OutFile target\out\window.png
```

### 版本和管道（同一台電腦開著好幾個 Yugodo 時）

同一台電腦可能同時開著正式版、開發版、測試版或舊版。每個視窗報出自己是哪一份（`src/build_info.rs`），不同管道用不同的埠，`yugodo-mcp` 只接跟自己同版本同管道的視窗。

| 管道 `channel` | 標示 `label` 的樣子 | 控制埠 |
| --- | --- | --- |
| `release`（正式版） | `Yugodo v0.1.4 正式版` | 4191–4206 |
| `dev`（開發版） | `Yugodo 開發版 v0.1.4 · main · 231b5e6` | 4250–4265 |
| `test`（測試版） | `Yugodo 測試版 · v0.1.4 · 231b5e6` | 4270–4285 |

- **在哪裡看**：`GET /api/window` 和 `/panel/hello` 多了 `version`、`channel`、`commit`（7 碼）、`branch`、`dirty`（建置時有沒提交的改動，`label` 的 commit 後面會加 `+dirty`）、`label`。視窗標題結尾、聊天面板右上角也顯示 `label`。v0.1.3 和更早的視窗沒有這些欄位。
- **管道怎麼決定**：建置時由 `build.rs` 蓋章。讀環境變數 `YUGODO_CHANNEL`（`release`／`dev`／`test`，其他值建置失敗）；沒設就是 `dev`，所以從 repo 跑或建置的一律是開發版。正式發布的打包腳本（`tools/yugodo-install/package.ps1`、`package-mac.sh`，GitHub Actions 的 release-win／release-mac 都是跑它們）明確設 `release`，打包前再用 `yugodo-mcp --identity` 確認不是 `release` 就停。commit 和 branch 用 git 取得，取不到寫 `unknown`。測試版：`YUGODO_CHANNEL=test cargo build --release --bin yugodo --bin yugodo-mcp`。
- **只給測試用的覆寫**：執行時的 `YUGODO_CHANNEL_OVERRIDE=dev|test` 只對開發版、測試版的程式有效；正式版的程式一律是正式版，任何程式也不能被改成正式版。`YUGODO_PORT` 照舊可以指定任何埠（測試用），但身分欄位不會因此改變。
- **埠段為什麼這樣選**：正式版維持 4191–4206，已經裝好的客戶不受影響。開發版、測試版放在 4300 以下，因為面板模擬器（`tools/mcp-app-host`）用 4310–4312、`yugodo-mcp serve --http` 預設 4210。
- **`yugodo-mcp` 怎麼挑視窗**：三段埠一起平行掃（48 個埠，各自一條執行緒，連不上的 300 ms 就放棄，所以跟以前只掃 16 個差不多快）。`version` 和 `channel` 都一樣的才用；開發版、測試版 commit 不同時照樣用，但會提醒。其他的不用，改成用白話告訴 AI，例如「這台電腦另外還有「Yugodo 開發版 v0.1.3 · main · 231b5e6」在埠 4250」「找到沒有版本資訊的舊版 Yugodo 在埠 4191（v0.1.3 或更早）…要不要…更新」。這些話放在 `yugodo_windows`、`yugodo_open`、`yugodo_panel` 結果的 `other_yugodo`、每次 `yugodo_status` 的最後一段、找不到同版視窗時的錯誤訊息，以及這個行程第一個工具結果的最後。指定 `port` 指到別的版本也會拒絕並說明。沒有同版視窗時，`yugodo_open` 開 `yugodo-mcp` 同資料夾的 `yugodo.exe`（有 `start.ps1` 就用它，沒有就直接啟動、等它在同管道的埠上回應）；只有正式版在同資料夾找不到時才退回安裝資料夾。
- **面板**：`yugodo_panel` 的結果帶 `label`；面板的 CSP（`connectDomains` 和 `openai/widgetCSP`）只列這個 `yugodo-mcp` 自己管道的 16 個埠（127.0.0.1 和 localhost 各一份）。面板只從工具結果和直連本機的 `hello` 拿標示，不為了它經過聊天 App 或中繼問任何東西。
- **`yugodo-mcp --identity`**：印一行 JSON（`version`、`channel`、`commit`、`branch`、`dirty`、`label`、`ports`）。`--version` 也帶 `label`。

### 是哪個 AI 在改

好幾個 AI（不同對話、不同工具）可能同時在改同一個視窗。AI 先登記，之後每個請求帶上拿到的 id，視窗就知道每一步是誰、哪個對話做的：

- **登記**：`POST /api/agents/join`，JSON body：`name`（必填，例如 `Claude Code`）、`agent`（種類與版本）、`session`（對話 id）、`host_session`（桌面 app 側欄的對話 id，`local_…`）、`title`（這個對話在做什麼）、`cwd`、`pid`。回傳 `id`（`agent-1`…）和顏色。同一個 `session` 再登記拿回同一個 id，後來沒給的欄位沿用之前的。帳號、email 不要送。
- **之後的請求**：加標頭 `X-Agent: <id>`。不認得的 id 回 401（視窗重開過或忘掉了），重新登記就好。不帶標頭的請求照舊可以用，只是算匿名。
- **復原紀錄**：AI 改的每一步記下 `author`（`id`、`name`、`session`、`host_session`、`title`），AI 離開後也留著。AI 用 `POST /api/window/input` 送的虛擬滑鼠／鍵盤造成的修改（點面板、拖 3D 區），也算那個 AI 的。
- **3D 區右上角**：每個 2 分鐘內有送請求的 AI 一張標籤：顏色、名字 · 標題、上一步改了哪些數值（`節點.參數 舊值 → 新值`，一行一個，最多三行），以及最後的修改（復原紀錄的說明，沒有修改時是指令名稱）與幾秒前。標籤和游標不擋滑鼠。透明模式不畫。
- **卡片**：AI 10 秒內改過的卡片，外框變成那個 AI 的顏色，卡片右邊的值換成「名字 · 參數 → 新值」（同一張卡片改了好幾個參數就用逗號分開，兩個 AI 改同一張卡片時顯示後改的那個）。卡片的 key 就是節點 id（`camera`、`light`、`scene`、`character/0/model`…）。
- **AI 的滑鼠**：每個 AI 一個同顏色、帶名字的箭頭。AI 改了一張卡片，箭頭就從原本的位置移到那張卡片的名稱上，再點一下。移動照手繪動畫的做法打關鍵點：起點、一個 in-between（breakdown，走到一半、往側邊偏路程的 12%，所以路線是弧線）、稍微超過卡片一點（overshoot，路程的 4%，最多 7 點）、卡片。前 78% 的時間走弧線（緩入、加速、緩出），後 22% 從超過的地方收回來；路程越長花越久（0.38～0.85 秒）。到了以後箭頭按下去再彈回（0.22 秒），同時一圈圓往外擴散、淡出（0.55 秒，ease-out）。時間都用介面每張畫面的時鐘算，所以每張畫面都會動。卡片不在畫面上（面板關著、分類收起來、捲到看不到）時移到 3D 區中間。AI 用 `POST /api/window/input` 送虛擬滑鼠時，箭頭直接跟著那個位置走。兩者看哪個比較新。
- **清單**：`GET /api/agents`（`GET /api/window` 的 `agents` 也有）：每個 AI 的資料、`active`、幾秒前出現、送了幾個請求、做了幾步修改、最後的動作、游標位置。30 分鐘沒請求就忘掉，最多記 32 個；`POST /api/agents/leave`（帶 `X-Agent`）馬上移除。
- AI 自己報的資料不驗證：控制介面只聽 127.0.0.1，連得進來的本來就在這台電腦上。

`tools\yugodo-agent.ps1` 幫 AI 做這些事，身分從環境變數讀（Claude Code 的 `CLAUDE_CODE_SESSION_ID`、`CLAUDE_CODE_HOST_SESSION_ID`、`AI_AGENT`、`CLAUDE_PID`；其他 AI 設 `YUGODO_AGENT_NAME`、`YUGODO_AGENT_SESSION`）：

```powershell
powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 join -Title "場景燈光"
powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 call -Path "/api/window/node?id=scene&param=yaw" -Body 30
powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 call -Path /api/window/input -BodyFile drag.json
powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 list
powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 leave
```

`call` 需要時先登記、遇到 401 自動重新登記，預設 `POST`（`-Method GET` 讀取）。多個視窗時用 `-Port`。從別的 shell 用 `powershell -File` 呼叫時，`-Body` 裡的雙引號可能被吃掉，JSON 物件改用 `-BodyFile`。

### 收在系統匣（`--hidden on`、`POST /api/window/show`）

AI 開的 Yugodo（`yugodo-mcp` 的 `yugodo_open`、安裝程式、`start.ps1 -Hidden` 或環境變數 `YUGODO_START_HIDDEN=1`）在 Windows 上用 `yugodo window --hidden on` 啟動：視窗不出現、不在工作列，只有通知區域（系統匣）的 Yugodo 圖示，選單是「顯示視窗」「結束」（跟著視窗裡選的語言，沒選過就看安裝時的語言、再看系統語言；不是繁體中文時是 Show window／Quit），點圖示也會顯示視窗。視窗其實用 DWM cloak 藏起來，照樣每秒畫 60 張，聊天面板的即時畫面不受影響。程式在 `src/tray.rs`，記錄在 `docs/LOG/2026-12-10_tray-panel.md`。

- `GET /api/window` 多了 `hidden`：收在系統匣時是 `true`。
- 叫出視窗：系統匣選單、面板右下角按鈕（`POST /panel/show`），或 `POST /api/window/show`（`yugodo_open` 帶 `show: true`）。
- 用這種方式開的視窗，按視窗的關閉鈕（或 Alt+F4）會收回系統匣，不會結束；真的要結束用系統匣的「結束」（有沒存的改動時會把視窗叫出來問），或 `POST /api/window/close`。
- 自己連按兩下 `yugodo.exe`、從命令列跑 `yugodo window` 沒帶 `--hidden on`：跟以前一樣直接顯示視窗，沒有系統匣圖示。
- `yugodo.exe` 改成 Windows 視窗程式，任何方式啟動都不會跳出黑色主控台視窗；在終端機打 `yugodo info`／`render`／`bench`／`help` 時會接回那個終端機印出結果（終端機不會等它結束，提示字元可能先出現）；導到檔案或管線的輸出照舊。
- 其他平台忽略 `--hidden`，照常顯示視窗。

### 聊天面板直連（`/panel/...`）

網頁版聊天（claude.ai、chatgpt.com）開在同一台電腦時，Yugodo 面板（MCP App）直接連這個視窗，不經過 AI 雲端和中繼。程式在 `src/panel_direct.rs`，記錄在 `docs/LOG/2026-12-09_panel-localhost.md`。

- **票**：`POST /api/panel/ticket`（一般本機請求，帶 `X-Agent` 就算那個 AI 的）回 `ticket`、`port`、`header`、`idle_s`、`life_s`。`yugodo-mcp` 在 `yugodo_panel` 時自動要一張，放在工具結果的 `_meta["yugodo/direct"]`，模型看不到。15 分鐘沒用失效、最長 4 小時，最多同時 32 張。
- **用法**：`/panel/...` 每個請求都帶 `X-Yugodo-Panel: <票>`。GET `hello`（也回這個視窗的 `version`、`channel`、`commit`、`label`）、`status`、`models`、`stats`、`frame.jpg?w=`、`stream?w=&h=&fps=&q=`；POST `view`（preset、yaw、pitch、dist、panx／pany／panz、reset）、`light`（az、el、reset）、`animation?run=`、`undo`、`redo`、`model?name=`（換完自動調到不穿模）。面板的改動算要票的那個 AI 的復原步驟。2026-12-09 起面板只看畫面（沒有按鈕），只用 `hello` 和 `stream`；其他路徑留著，給測試和之後的面板用。面板載入後不經過聊天 App 叫任何工具（不送 `tools/call`，避免每張圖都經過中繼）：連不到本機就只留 `yugodo_panel` 結果附的那張圖和提示，「重新連線」和斷線後的退避重試都只打本機的 `hello`。
- **滑鼠和顯示視窗**（2026-12-10）：面板上的滑鼠跟視窗裡一樣（左鍵拖曳旋轉、右鍵／中鍵／Shift＋左鍵拖曳移動、Ctrl＋左鍵拖曳移燈光、滾輪縮放、雙擊回預設視角），送 POST `pointer?kind=rotate|pan|light|zoom|reset&dx=&dy=&h=&notches=`：`dx`、`dy` 是面板上的 CSS 像素，`pan` 另帶畫面高度 `h` 讓滑鼠下的點跟著走，`zoom` 的 `notches` 正值拉近；每個值限 ±4000、`h` 至少 16。不等視窗回覆就回 `{"ok":true}`；面板把移動累加起來，一次只送一個請求。右下角按鈕送 POST `show`，把收在系統匣的視窗叫出來並移到最前面。這兩個是使用者自己的手，不算 AI 的復原步驟；拖曳和滾輪停 0.5 秒才算一步，跟視窗裡一樣。
- **串流** `stream`：一條長回應，每格是 4 位元組 little-endian 長度＋JPEG（長度 0 是保活）；只有有人在看時視窗才在 GPU 上縮圖、讀回、編碼，最多同時 8 條（多的回 429）。
- **跨站**：只有 `Origin` 符合白名單的網頁拿得到 CORS 回應（預設 `https://*.claudemcpcontent.com`、`https://*.web-sandbox.oaiusercontent.com`；環境變數 `YUGODO_PANEL_ORIGINS` 可以逗號分隔再加，例如模擬器的 `http://localhost:4311`）。其他來源連預檢都是 403。`/api/...` 照舊拒絕所有跨站請求。

### 自動介面的建議泡泡

視窗的規則引擎依照舞台、模型、場景、追蹤裝置與先前完成的操作建立選單。原生視窗、MCP App 面板及 AI 讀取同一份資料。舞台穩定約 0.8 秒後開始顯示。

| 操作 | 介面 |
|---|---|
| 讀取選單 | `GET /api/window/suggestions` 或 `yugodo_suggestions`。快照版本 3，含 `enabled`、`revision`、`suggestions`、`ai_generation` 和 `menu`。初始圓球預設收合。視窗與面板分別在 menu.welcome_seen 和 menu.panel_welcome_seen 記錄是否按過「下一步」，面板以 POST `/panel/suggestions/action?do=welcome_next` 確認。展開後首頁四個設定操作，另有一個文字連結。手機與 webcam 在 secondary 附上雙語追蹤類型。 |
| 換輪／返回 | `POST /api/window/suggestions/action?do=enter&round=<id>&revision=N` 或 `do=back`。面板在本地記錄自己的路徑。 |
| 點選與收合 | `do=run&id=<id>&revision=N&choice=<值>` 提交選項；`do=dismiss` 關閉一項建議，`do=collapse`／`expand` 收合或展開。 |
| 自動介面偏好 | `do=enable`／`disable` 切換；`do=reset` 清除完成、關閉和自訂建議，回到首輪。 |
| AI 更新建議 | `POST /api/window/bubbles` 或 `yugodo_bubbles`，提交 `revision` 和 `options`。每項提供 `label`，並從現有 `round` 或待編輯的 `prompt` 中擇一。提供二至三項，或用空陣列恢復自動建議。修訂過期回 409。 |

例如 AI 可讀取現況，以目前的 revision 提交下列兩個選項。使用者選取後才會執行下一步。

```json
{"revision":12,"options":[{"label":"選一位角色","round":"character"},{"label":"請 AI 調光","prompt":"請幫我把舞台燈光調暖一點。"}]}
```

- 每個一般選單都有 `id=talk_ai, kind=chat_link` 小字連結。使用者點擊後回到此視窗最近操作者的 AI 聊天；面板使用本機票券 POST `/panel/suggestions/action?do=return_chat`。成功回 200，缺少該操作者的精確連結回 409。AI 提供的建議句仍能使用草稿編輯器。選單的 `enter`、`back`、`action` 用於導航或提交，`picker` 提供角色、場景或裝置選項，`qr` 顯示手機配對碼，`chat`、`prompt` 開啟對話輸入。角色與場景選項取自視窗目前可用的資源。
- 面板用本機票券讀取 `/panel/suggestions`、`/panel/suggestions/thumbnail` 和 `/panel/suggestions/qr.svg`，在 `/panel/suggestions/action` 提交使用者操作。選單支援 `rev` 以略過重傳。畫面保護區與主要角色的投影（`menu.primary_actor`）隨角色位置更新。
- 支援使用者送訊的聊天主機會在面板的讀取請求帶 `chat=1`。獨立視窗在只有一個可用面板時可交出草稿，原票券取得 `native_draft` 後以 `POST /panel/chat/ack?id=N` 確認。傳送訊息到聊天須由使用者按下送出。沒有聊天主機時保留文字並提供複製。
- 原生視窗及聊天面板共用自動建議，面板泡泡直接連本機；截圖、面板串流和 Spout 影像本身不含泡泡，面板在視訊上方另行繪製。

### 登記返回聊天的位置

在 `POST /api/agents/join` 可附上選填的 `chat_url`。接受 Codex 的 `codex://threads/<UUID>`、ChatGPT 的 `https://chatgpt.com/c/<UUID>`、Claude 的 `https://claude.ai/chat/<UUID>`。工具使用本機 Codex 提供的 `CODEX_THREAD_ID`，其他 MCP 主機可於每次調用帶上 `_meta["yugodo/chat_url"]`，或在會修改舞台的工具參數附上確切的 `chat_url`。獨立程序可明確設定 `YUGODO_CHAT_URL`。最近的操作者成功改變舞台才更新返回目標，沒有提供對話連結時回報無法返回。

### 安全

- 控制視窗的路徑和其他路徑受到同樣的檢查；另外限定用 `POST`，而且只會改這支程式自己的畫面。唯一會讀檔案的是 `/api/window/workspace`，它只接受左選單清單裡已有的工作資料夾，讀那裡的 `workspace.json`；控制介面不會寫任何檔案（儲存工作資料夾只能從介面按）。
- 只綁定 `127.0.0.1`（正式版埠 4191、開發版 4250、測試版 4270，多開時依序往後，各 16 個），區網裡其他裝置連不到，Windows 防火牆也不會跳出詢問視窗。
- `Host` 標頭不是 `127.0.0.1` 或 `localhost` 的請求一律拒絕（403），避免惡意網站用 DNS 重新綁定的手法連進來。
- 帶著其他網站 `Origin`、或瀏覽器標示為跨站（`Sec-Fetch-Site: cross-site`）的請求也拒絕。
- 模型名稱有三道檢查，任何一道不過就拒絕：
  1. 名稱本身不能有 `..`、反斜線、磁碟代號、開頭的 `/`、控制字元，最多一層資料夾，而且必須以 `.vrm` 結尾。
  2. 必須出現在 `models` 資料夾的實際清單裡。
  3. 解析成實際路徑之後，必須還在 `models` 資料夾底下。
