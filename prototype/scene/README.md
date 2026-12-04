# scene：一般 glTF / GLB 場景讀取器

讀**非 VRM** 的 glTF 2.0（`.glb`，或 `.gltf` 加上 `data:` URI 或同資料夾的檔案），產生靜態場景：網格、PBR 材質、貼圖、節點變換、相機、燈光（`KHR_lights_punctual`，另外把 Hubs 的平行光元件也轉成燈光）。輸出格式盡量和 `prototype/yugodo/src/model.rs` 一致，方便直接接進檢視器。

獨立的 crate（`Cargo.toml` 有空的 `[workspace]`），依賴 `glam 0.34.3`、`bytemuck 1.25`（和 yugodo **同版本**，所以 `Mat4`、`Vec3`、`Vertex` 在兩邊是同一個型別），以及 `serde_json`。不依賴也不修改 yugodo。

```powershell
cd prototype\scene
cargo test
cargo run --release --example report -- ..\yugodo\scenes\hubs-surrounded-lake\Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb
```

## 用法

```rust
let scene = scene::load_file(Path::new("scenes/shapespark-example-room/shapespark-example-room.glb"))?;
// 或 scene::load_bytes(&bytes, "name.glb", Some(folder), LoadOptions::default())
for d in &scene.draws {
    let stream = &scene.streams[d.stream];          // 頂點
    let world = scene.palette[d.joint_offset as usize]; // 這個網格節點的世界矩陣
    let mat = &scene.materials[d.material];         // 最後一個是預設材質
}
```

## 輸出結構（和 yugodo `model.rs` 對照）

| scene | yugodo `model.rs` | 說明 |
| --- | --- | --- |
| `Vertex { position, normal, uv, joints, weights }` | `model::Vertex` | **完全相同**的 56 位元組格式（`#[repr(C)]`、`Pod`）。場景不做蒙皮：`joints = 0`、`weights = [1,0,0,0]`，所以 yugodo 處理沒有蒙皮的網格的方式可以直接用。 |
| `VertexStream { vertices, uv1, colors, tangents, generated_normals, generated_tangents }` | `VertexStream { vertices, morph }` | 同樣依 accessor 去重複，多個 primitive 共用一個 stream。多了 `uv1`（TEXCOORD_1）、`colors`（COLOR_0）、`tangents`（見「切線」），沒有 morph。沒有 NORMAL 時用三角形算出平滑法線（`generated_normals = true`）。這些都是和 `vertices` 等長的**另外的陣列**，`Vertex` 本身維持 56 位元組不變。 |
| `DrawItem { stream, indices, material, node, joint_offset, sort_center, order }` | `DrawItem` | 欄位相同，多一個 `node`。`joint_offset` 指向 `palette` 裡這個網格節點的世界矩陣（對應 yugodo 的 `PaletteSlot::Node`）。`indices` 一律是 `u32` 的三角形清單（strip 和 fan 已經轉好）。 |
| `palette: Vec<Mat4>`、`palette_nodes` | `palette`、`palette_layout` | 每個網格節點一個矩陣；同一個網格被兩個節點使用時，會有兩個矩陣、兩組 draw。 |
| `TextureSrc { image, sampler, extension_source }` | `TextureSrc { image, sampler }` | `SamplerDesc` 完全相同。 |
| `ImageSrc { name, mime_type, format, size, bytes }` | `ImageSrc { name, range }` | 這裡直接帶著**編碼過的**圖片位元組（GLB 內嵌、`data:` URI 或外部檔案都一樣）。`format` 是看檔頭判斷的，解碼時要依它，不要依 `mime_type`（兩個 Hubs 場景都有宣告成 JPEG、實際是 PNG 的圖）。 |
| `TexRef { texture, tex_coord, offset, scale, rotation }` | `vrm::TexRef` | 欄位相同，`KHR_texture_transform` 已經套進去。 |
| `Material` | `vrm::MaterialDesc` | 這裡是完整的 glTF PBR：基底色與貼圖、金屬度、粗糙度與其貼圖、法線貼圖與強度、遮蔽貼圖與強度、自發光（已乘上 `KHR_materials_emissive_strength`）、alpha 模式與門檻、雙面、`unlit`、材質擴充清單。**最後一個是預設材質**，和 yugodo 一樣。 |
| `nodes: Vec<Node>` | `node_world` | 每個節點的名稱、父節點、區域與世界矩陣、網格、是否可見、Hubs 元件名稱。 |
| `cameras`、`lights`、`markers` | （無） | 見下面。 |
| `bounds_min`、`bounds_max` | 同名 | 只算可見的 draw。 |
| `report`、`warnings` | `info.warnings` | 見「報告」。 |

### 切線

- 檔案有 `TANGENT` 就直接讀（`[x, y, z, w]`，glTF 定義：副切線 = `cross(normal, tangent.xyz) * w`）。
- 沒有的話，**只對有法線貼圖的材質用到的 stream** 產生，`generated_tangents = true`。用的是法線貼圖指定的那組 UV（`normalTexture.texCoord` 0 或 1）。
- 算法（`scene::generate_tangents`）：每個三角形依位置與 UV 算出切線和副切線，依面積加權累加到頂點，再對法線做 Gram–Schmidt 正交化，`w` 是左右手。這是 MikkTSpace 的基礎算法。在平滑、沒有鏡射的網格上結果相同；差別主要在 UV 接縫和鏡射的那一半：MikkTSpace 會在那裡把頂點拆開，這裡共用頂點。
- glTF 的 V 是往圖片下方增加，法線貼圖的 +Y 卻是圖片的上方，所以計算時先把 V 反過來。一個沒有鏡射、U 沿 +X 的平面會得到 `(1, 0, 0, 1)`，和 Blender 的 glTF 匯出值相同（有單元測試）。
- 不需要切線的 stream，`tangents` 是 `None`，不佔記憶體。

### 節點與可見性

- 世界矩陣的算法和 yugodo 相同：`matrix` 有效就用它，否則 T × R × S；父節點以 `children` 為準；重複或循環的連結會忽略並記警告。場景**沒有**轉向（VRM 0.x 的半圈旋轉只適用角色）。
- 只顯示預設場景（`scene`）裡連得到的節點。
- **Hubs 輔助網格**：`MOZ_hubs_components.visible.visible = false` 的節點和它底下的節點都隱藏（Hubs 的導航網格 `navMesh`、碰撞網格 `trimesh`）。`LoadOptions { hubs_visibility: false }` 可以關掉這個行為。

### 相機、燈光、標記

- `Camera { name, node, world, projection }`：glTF 相機，透視或正交。看向節點的 -Z、上方是 +Y。
- `Camera::view_matrix()`（去掉節點的縮放後取反矩陣）、`Camera::projection_matrix(視窗長寬比)`：右手座標、深度 0..1，和 yugodo 用的 `glam::camera::rh::proj::directx` 同一套；檔案沒有 `zfar` 時用無限遠的投影。
- `Light { name, node, world, kind, color, intensity, range, source }`：
  - `KHR_lights_punctual` 的平行光、點光、聚光（內外錐角）；顏色是線性 RGB，強度用該擴充的單位（平行光 lux、點光與聚光 candela）。
  - Hubs 的 `directional-light` 元件也轉成平行光（`source = Hubs`）：`#rrggbb` 顏色換算成線性，強度沿用 Hubs（three.js）的數值。
  - 方向都是節點的 -Z。
- `Marker { kind, name, node, world }`：目前是 Hubs 的 `spawn-point`。可以當作**角色站立位置**的候選。

### 燈光強度與換算

`Light` 的方法：

- `position()`、`direction()`：方向是節點的 -Z。
- `distance_attenuation(d)`：點光和聚光的距離衰減，照 KHR_lights_punctual：平方反比 `1 / d²`；有 `range` 時再乘上 `clamp(1 − (d / range)⁴, 0, 1)²`，在 range 處平滑降到 0。平行光是 1。
- `spot_attenuation(cosθ)`：聚光的錐角衰減：內錐角以內是 1，外錐角以外是 0，中間是 `t²`，其中 `t = (cosθ − cos外) / (cos內 − cos外)`。
- `illuminance_at(點)`：到達該點的光量，單位一律是 **lux**（平行光就是 `intensity`；點光和聚光是 `candela × 衰減`）。

KHR_lights_punctual 用的是物理單位：平行光是 lux（lm/m²），點光和聚光是 candela（lm/sr）。換算到繪圖用的數值，建議這樣做：

```
shader 裡的光 = color × illuminance_at(p) × exposure
exposure = 1 / 參考照度
```

- **參考照度**：可以用場景裡最亮的平行光的 lux。這樣主光等於 1.0，正好是一般即時繪圖慣用的主光強度尺度；如果檢視器的主光用的是別的尺度，把 exposure 再乘上那個值即可。沒有平行光時，用一般室內的 300 lux 左右當參考。
- 太陽 10 萬 lux、燈泡 100 cd 這種比例差距很大，用 exposure 統一換算，就不用每盞燈各調一次。
- **Hubs 的燈**（`source = Hubs`）不是物理單位，是 three.js 舊版的強度（湖景 4、空地 1）。直接當作相對倍數乘上去就好，不要套用 lux 的換算。
- 光的顏色（`color`）已經是線性 RGB。

### 背景執行緒讀取

- 讀取完全在 CPU 上：不用視窗、不用 GPU、沒有全域狀態；`Scene` 是 `Send + Sync`（有編譯期檢查）。可以在背景執行緒呼叫 `load_file`，再用 channel 把結果交給繪圖執行緒（測試 `loads_on_a_background_thread` 就是這樣做的）。
- 圖片**沒有解碼**，只帶著編碼過的位元組。解碼（`image` 套件）也可以放在同一個背景執行緒，做完再交給繪圖執行緒上傳。
- 讀取時間（客廳 63 MB、116 萬三角形）：release 約 0.1 秒；debug 約 0.5 秒。yugodo 的 `Cargo.toml` 已經讓依賴套件在 debug 也開最佳化，接上之後應該接近 release 的時間。介面目前量到的 275 ms 多半包含圖片解碼和上傳。

### 安全

- 輸入視為不可信任：所有長度、索引、accessor 範圍都有檢查；檔案上限 512 MB、頂點 1,600 萬、索引 9,600 萬、draw 5 萬；壞掉或被截斷的檔案回傳錯誤，不會 panic（有測試）。
- `.gltf` 參照的外部檔案**只讀同資料夾裡的單純相對路徑**：`..`、絕對路徑、`http:` 之類都拒絕。`load_bytes` 沒給資料夾時，不讀任何外部檔案。
- 不支援 sparse accessor（遇到時那個 primitive 會跳過並記警告）。

## 支援的擴充

| 擴充 | 處理方式 |
| --- | --- |
| `KHR_lights_punctual` | 讀成 `Light` |
| `KHR_materials_unlit` | `Material::unlit` |
| `KHR_texture_transform` | 套進 `TexRef` |
| `KHR_materials_emissive_strength` | 乘進 `Material::emissive` |
| `KHR_mesh_quantization` | 整數型的頂點屬性依 `normalized` 規則轉成浮點數 |
| `MOZ_hubs_components`（部分） | `visible`、`directional-light`、`spawn-point`。其他元件列在報告的 `ignored_hubs_components` |

其他擴充都列在 `report.unsupported_extensions`。`extensionsRequired` 裡如果有 `KHR_draco_mesh_compression` 或 `EXT_meshopt_compression`，幾何資料讀不出來，整個檔案回傳錯誤；只是「用到」而沒有「必須」時，跳過那些 primitive。`KHR_texture_basisu`、`EXT_texture_webp` 的來源記在 `TextureSrc::extension_source`，圖片本身照樣載入，但格式是 KTX2 或 WebP（yugodo 目前解不開）。

## 報告（`scene.report`）

計數：節點、網格、draw、頂點、三角形（只算可見的）、隱藏的節點與三角形、材質（BLEND／MASK／雙面／unlit 各多少）、BLEND 的 draw 數、貼圖、圖片（各格式數量、總位元組、最大尺寸、非 2 的次方的張數、宣告格式與實際不符的圖片）、用到哪些貼圖種類、TEXCOORD_1、頂點色、32 位元索引、補算法線的 stream 數、`data:` URI 與外部檔案的 buffer 數、相機、燈光、標記、不支援的擴充、沒處理的 Hubs 元件。

`report.viewer_gaps()` 依這些數字，列出 yugodo 的繪圖目前還缺什麼（以 2026-11 的 yugodo 為準：非 MToon 材質只用基底色與基底色貼圖、只用 TEXCOORD_0、沒有場景燈光）。

## 四個場景的結果

`cargo test` 用 `prototype/yugodo/scenes/` 的四個場景測試。下面的數字和之前另外用 Python 量的結果一致（見 `scenes/SOURCES.md`）。

| 場景 | 三角形（可見） | draw | 材質 | 圖片 | 相機／燈光／標記 | 讀取時間（release） |
| --- | ---: | ---: | --- | --- | --- | ---: |
| `shapespark-example-room.glb` | 1,164,921 | 140 | 74（BLEND 9） | 31（JPEG 26、PNG 5，非 2 的次方 19） | 0／0／0 | 94 ms |
| `concert.gltf`（`data:` URI） | 77,396 | 71 | 15 | 0 | 0／0／0 | 18 ms |
| `Surrounded_Lake_…glb` | 30,654（另有隱藏的 61,377） | 2 | 4 | 5 PNG（1 張宣告錯誤） | 1／1／4 | 7 ms |
| `Wide_Open_Space_…glb` | 2（另有隱藏的 34） | 1 | 3 | 3 PNG（1 張宣告錯誤） | 1／1／4 | 1 ms |

### 欄位使用（`report.used_fields`、`report.attributes`）

數字是「可見的 draw 用到的材質裡，有幾個設定了這個欄位」；頂點資料是「可見的 stream 裡，有幾個有這個資料」。只列出出現的欄位。

| 欄位 | Shapespark 客廳 | 演唱會舞台 | Hubs 湖景 | Hubs 空地 |
| --- | ---: | ---: | ---: | ---: |
| 用到的材質 | 74 | 15 | 2 | 1 |
| `baseColorFactor`（不是白色） | 38 | 12 | 1 | — |
| `baseColorTexture` | 32 | — | 1 | 1 |
| `metallicFactor`（不是 1） | 68 | 12 | 2 | — |
| `roughnessFactor`（不是 1） | 65 | 12 | 1 | — |
| `metallicRoughnessTexture` | — | — | 1 | 1 |
| `normalTexture` | — | — | 2 | 1 |
| `occlusionTexture` | — | — | 1 | — |
| `texCoord1`（貼圖用第二組 UV） | — | — | 1（水面的遮蔽） | — |
| `emissiveFactor` | 1（燈球） | 3（燈條、燈具） | — | — |
| `emissiveTexture`、`KHR_materials_emissive_strength`、`KHR_texture_transform`、`normalTexture.scale`、`occlusionTexture.strength` | — | — | — | — |
| `alphaMode.BLEND` | 9 | — | 1（水面） | — |
| `doubleSided` | 74 | 15 | 1 | — |
| 其他材質擴充 | 1（clearcoat） | — | — | — |
| 頂點：`TEXCOORD_1` | 17 個 stream（沒有材質用） | — | 1 | — |
| 頂點：切線 | — | — | 2（產生） | 1（產生） |

所以要讓四個場景都正確，繪圖需要的是：**金屬度與粗糙度**（四個都要，客廳和舞台只用係數，Hubs 用貼圖）、**自發光**（客廳、舞台）、**法線貼圖與切線**、**遮蔽**、**TEXCOORD_1**（Hubs）、**透明排序**（客廳、湖景）。`KHR_texture_transform`、`emissive_strength` 這四個場景都沒用到，但已經讀進來了，之後的場景可以直接用。

### 每個場景需要、但還不支援的東西

| 場景 | 這個讀取器不支援的擴充 | yugodo 繪圖還缺的部分 |
| --- | --- | --- |
| Shapespark 客廳 | `KHR_materials_clearcoat`（只有一個材質用到：畫框的襯紙，忽略它影響很小） | 金屬度與粗糙度、自發光（燈球）、9 個透明 draw 的排序、116 萬三角形與 25 MB 圖片的效能 |
| 演唱會舞台 | 無 | 金屬度與粗糙度、自發光（舞台燈條） |
| Hubs 湖景 | 無（`MOZ_hubs_components` 的 `skybox`、`shadow`、`scene-preview-camera` 沒有處理） | 金屬度與粗糙度、**法線貼圖**（檔案沒有 TANGENT，要自己算切線）、**遮蔽貼圖**、**TEXCOORD_1**（水面的遮蔽用第二組 UV）、1 個透明 draw（水面）、場景燈光、天空 |
| Hubs 空地 | 無（同上） | 金屬度與粗糙度、法線貼圖、場景燈光、天空 |

四個場景都**不需要** KTX2、Draco、meshopt、WebP、光照貼圖擴充或透明玻璃（transmission）。

## 放置角色（`scene::placement`）

找出角色可以站的位置，避免角色卡在幾何裡（例如舞台場景原點附近那塊高 2 公尺、中空的黑色舞台量體）。純 CPU，不用視窗或 GPU，可以和 `load_file` 一起放在背景執行緒。

```rust
use scene::placement::{Capsule, Collider, SpawnOptions};
let collider = Collider::build(&scene);                         // 加速結構
let spot = collider.find_spawn(Capsule::default(), &SpawnOptions::default());
character.set_root(spot.position);                               // 腳底位置（世界座標，公尺）
let row = collider.find_spawns(Capsule::default(), &SpawnOptions::default(), 3, 1.0); // 三個角色並排，間距 1 m
// 只要一次：scene::placement::find_spawn(&scene, Capsule::default(), None)
```

### 型別

| 型別 | 欄位 |
| --- | --- |
| `Capsule { height, radius }` | 直立的膠囊，從腳底算起。預設 1.7 m、半徑 0.25 m。 |
| `SpawnOptions` | `preferred: Option<Vec2>`（起點的 X、Z；`None` = 先用場景提示，再從原點找）、`preferred_height`（同一處有好幾層地板時，選最接近這個高度的，預設 0）、`max_slope_deg`（30）、`headroom`（頭上再留 0.1 m）、`skin`（膠囊底部離地 0.05 m，地毯、接縫這種小起伏不算碰到）、`max_step`（腳印範圍內地板高低差 0.1 m）、`transparent_ground`（能不能站在透明面上，例如水面，預設不行）、`search_step`（搜尋間距，預設等於半徑、至少 0.2 m）、`search_radius`（預設整個場景）。 |
| `Spawn { position, ground_y, normal, kind, tested }` | `position` 是腳底位置；`normal` 是地板法線（朝上）；`kind` 是怎麼找到的；`tested` 是試過幾個點。 |
| `SpawnKind` | `Hint(名稱)`：在場景提示附近；`Search`：從起點向外搜尋找到；`Outside`：找不到，放在場景前方（+Z 側、包圍盒外 0.5 m，高度用那裡的地面或包圍盒底部），介面應該提示使用者。 |
| `GroundHit { y, normal, opaque }` | 垂直射線打到的面。`normal` 是檔案裡的**正面**方向（依頂點法線判斷，所以雙面材質也分得出上下）：地板朝上，箱子底面朝下。 |

### `Collider` 的方法

| 方法 | 說明 |
| --- | --- |
| `build(&scene)` | 把可見的 draw 轉成世界座標的三角形，依 X／Z 放進均勻格子（每格平均約 24 個三角形，最多 512 × 512 格，最小 5 cm）。隱藏的 Hubs 輔助網格不算。`stats` 有三角形數、格子大小、建立時間。 |
| `ground_hits(x, z)` | 這條垂直線上所有的面，由高到低。 |
| `ground_below(x, z, from_y)`、`ceiling_above(x, z, from_y)` | 某個高度以下最高的面、以上最低的面。 |
| `inside_solid(x, y, z)` | 是否在封閉的量體裡面：正上方第一個面如果**朝上**，就是從裡面看到某個東西的頂面（中空的方塊、舞台量體、水面底下）。 |
| `capsule_overlaps(capsule, feet, skin)` | 膠囊是否碰到任何三角形：沿軸每半個半徑放一顆球，用三角形最近點判斷（誤差小於半徑的 3%）。 |
| `stand_at(capsule, x, z, &opts)` | 這個 X、Z 能不能站，回傳採用的地板。 |
| `find_spawn(capsule, &opts)`、`find_spawn_avoiding(capsule, &opts, &已經站的位置)` | 找一個位置（避開其他角色）。 |
| `find_spawns(capsule, &opts, 人數, 間距)` | 多個角色沿 X 軸並排：第一個用 `find_spawn`，其他依 +1、−1、+2、−2… 個間距放，每個都檢查過、彼此不重疊；那一排被擋住時，改找附近空的地方。 |

### 判斷規則

一個點「可以站」要同時滿足：

1. **腳下是地板**：垂直射線打到的面，正面朝上，和水平夾角在 `max_slope_deg` 以內，而且不是透明材質（除非 `transparent_ground`）。
2. **腳踏實地**：腳印四個方向（0.7 倍半徑處）至少三個也有高低差在 `max_step` 以內的地板，所以不會站在舞台的邊緣外。
3. **不在量體裡**：見 `inside_solid`。舞台的黑色量體是中空的，高 2 m，1.7 m 的膠囊放得進去，只檢查膠囊會誤判可以站；這一條就是為了這個情況。
4. **膠囊加上 `headroom` 不碰到任何幾何**（底部留 `skin`）。

搜尋順序：

1. 沒有指定 `preferred` 時，先試**場景提示**，各自在提示附近（約 2 m）找：
   - Hubs 的 spawn-point 標記，以及名稱裡有完整單字 `spawn`、`start` 的節點；
   - 名稱裡有完整單字 `floor`、`ground` 的網格（從它的頂面中央開始找）。用完整單字判斷，所以 `background` 不算 `ground`；camelCase 和底線、數字也會拆開（`SpawnPoint_2`、`floor_01` 都算）。
2. 從 `preferred`（預設原點）**向外繞方形螺旋**，每圈由近到遠，範圍限制在場景包圍盒內。
3. 都找不到，就回傳 `Outside`。

### 四個場景的結果（預設設定，1.7 m 角色）

| 場景 | 位置 | 方式 | 建立結構（release／debug） | 搜尋 |
| --- | --- | --- | ---: | ---: |
| Shapespark 客廳（116 萬三角形） | (−0.18, 0, 0.52)，地板上 | `Hint("Floor")` | 53 ms／500 ms | 0.02 ms |
| 演唱會舞台 | (0, **2.10**, 0)，舞台面上（原點正好在中空的舞台量體裡，所以站到上面） | `Search` | 3 ms／33 ms | < 0.1 ms |
| Hubs 湖景 | (28.3, −0.12, −6.3)，湖岸 | `Search` | 1 ms／12 ms | 3.5 ms／28 ms |
| Hubs 空地 | (0, −0.1, −2)，spawn point | `Hint("Spawn Point (spawn-point)")` | < 0.1 ms | < 0.1 ms |

- **湖景**：Hubs 的 spawn point 在湖面上（Hubs 讓人走在水面），預設不能站在透明面上，所以會找到湖岸。設 `transparent_ground: true` 就會站在 spawn point 的水面上（y = −0.1）。
- **舞台**：檔案裡並排了四組舞台，原點在預覽圖那一組的舞台量體裡；結果是站在那個舞台的台面上。
- 並排三人（間距 1 m）在四個場景都成功，而且每個位置都通過同一組獨立檢查。
- **記憶體**：`Collider` 會複製一份世界座標的三角形。客廳約 50 MB（1,164,921 個三角形 × 36 位元組，加上格子索引）。放好角色後就可以丟掉；要常常重新放置的話，就留著重複使用。

## 接進 yugodo 的方式（建議）

介面 session 是 yugodo 唯一的修改者。下面的步驟給它參考，這次沒有改 yugodo。

1. **依賴**：`scene = { path = "../scene" }`。glam 和 bytemuck 版本相同，不會多編一份。
2. **載入**：工作資料夾的「場景」卡片選了檔案後，在背景執行緒呼叫 `scene::load_file`（客廳約 0.1 秒加上圖片解碼），完成後交給繪圖執行緒。
3. **頂點與 draw**：`scene.streams[*].vertices` 可以直接用 `bytemuck::cast_slice` 上傳成頂點緩衝。`draws` 的結構和角色相同，沿用角色沒有蒙皮的網格的路徑：每個 draw 用 `palette[joint_offset]` 當模型矩陣。場景是靜態的，palette 只要上傳一次。
4. **材質**（分兩步）：
   - **第一步**：把 `scene::Material` 轉成 yugodo 的 `MaterialDesc`（`shader = Pbr`、`base_color`、`base_tex`、`alpha_mode`、`alpha_cutoff`、`double_sided`，`render_queue` 依 alpha 模式設定）。這樣馬上就能看到四個場景的大致樣子。
   - **第二步**：在 PBR shader 補上下面這些。材質欄位和 glTF 的定義相同，可以直接照 glTF 參考實作（Khronos glTF-Sample-Viewer 的 `material_info.glsl`）：

     | 欄位 | shader 裡的用法 |
     | --- | --- |
     | `metallic`、`roughness`、`metallic_roughness_tex` | 貼圖的 **B 通道 × metallic**、**G 通道 × roughness**（線性，不是 sRGB）。 |
     | `normal_tex`、`normal_scale` + `stream.tangents` | 取樣 → `n = tex × 2 − 1`，`n.xy *= normal_scale`，用 `TBN = (T, cross(N, T) × w, N)` 轉到世界空間。切線要和法線一樣乘上模型矩陣（不含平移）。 |
     | `occlusion_tex`、`occlusion_strength` | **R 通道**；`ao = 1 + strength × (R − 1)`，只乘在環境光上，不影響直接光。 |
     | `emissive`、`emissive_tex` | `emissive × tex.rgb`（貼圖是 sRGB），直接加到輸出顏色；`emissive_strength` 已經乘進 `emissive` 了。 |
     | `TexRef.tex_coord` = 1 + `stream.uv1` | 這張貼圖改用第二組 UV（湖景的水面遮蔽就是這樣）。頂點緩衝要多一個 UV1 屬性；沒有 uv1 的 stream 可以填 0 或沿用 UV0。 |
     | `TexRef.offset / scale / rotation` | `uv' = T × R × S × uv`，和 yugodo 現有的 `KHR_texture_transform` 處理相同。 |
     | `unlit` | 不打光，只輸出基底色。 |

     切線、UV1、頂點色都是和 `vertices` 平行的陣列，可以各自放一個頂點緩衝（或在上傳時交錯合併）；沒有的 stream 就不綁那個緩衝，用 shader 裡的預設值。
5. **貼圖**：`ImageSrc.bytes` 用現有的 `image` 套件，依 `format` 解碼（`image::load_from_memory_with_format`），**不要相信 `mime_type`**。yugodo 的 `ImageSrc` 是指向 `Model::data` 的範圍；可以讓上傳函式另外接受「圖片位元組」的來源，或者在場景這一側組一個相容的結構。
6. **透明物**：`sort_center` 已經是世界座標，和角色的透明 draw 一起依攝影機距離排序。
7. **攝影機與比例**：場景是公尺、Y 朝上。鏡頭不能再自動框住整個場景，要以角色為中心（大場景的外框可能上百公尺）。角色的位置用 `placement::Collider::find_spawn`（或多人用 `find_spawns`）決定，不要直接放在原點；`kind == Outside` 時提示使用者。Hubs 空地的地面在 y = −0.1。
8. **燈光與天空**：`scene.lights` 可以用來設定主光的方向和顏色（Hubs 湖景是夕陽的橘光）。兩個 Hubs 場景的天空是程式產生的，模型裡沒有，需要檢視器自己畫漸層或天空盒。
9. **舞台**：`concert.gltf` 裡沿 X 軸並排了四組舞台。預覽圖那一組在 x ≈ −4 到 30。可以用 `nodes` 的名稱和世界矩陣，只畫其中一組，或在場景卡片提供位移設定。

## 測試

`cargo test`：
- `src/lib.rs` 單元測試 13 項：`data:` URI 與 base64、外部路徑限制、非 glTF 輸入、strip／fan 轉換、Hubs 顏色換算、`Vertex` 是 56 位元組、最小的 `.gltf`（沒有法線、預設材質、相機、聚光燈）、必須的 Draco 會被拒絕、平面的切線（`(1,0,0,1)`，鏡射時 `w = −1`）、退化 UV 與錯誤索引、燈光衰減（100 cd 在 2 m 是 25 lux、range、聚光錐角）、相機矩陣（忽略縮放、深度 0..1）、`Scene` 可以送到別的執行緒。
- `src/placement.rs` 單元測試 2 項：三角形最近點的各個區域、節點名稱拆字（`background` 不是 `ground`）。
- `tests/placement.rs` 7 項：
  - 合成場景（地板加上原點的中空方塊）：射線、`inside_solid`、膠囊碰撞；原點那一格不會站進方塊裡，而是站到方塊頂上；45° 斜坡只能回傳 `Outside`（放寬角度也不行，因為膠囊會切到坡面），20° 坡可以站；五人並排間距正確、不重疊。
  - 四個場景各自找到的位置都經過獨立檢查：膠囊沒碰到幾何、腳底就在地板上、地板朝上、不在量體裡；也量建立與搜尋的時間；並排三人也都通過。
  - 舞台站在 2.10 m 的台面上，並確認原點確實在量體裡；客廳從提示和從原點都找得到地板；湖景預設站湖岸，允許透明面時站在 spawn point 的水面上。
- `tests/scenes.rs` 9 項：四個場景的數字與外框、Hubs 隱藏與元件、關掉 Hubs 可見性時三角形變成 92,031、VRM 檔也能當一般 glTF 讀（`VRM` 列為不支援的擴充）、截斷與損壞的檔案不會 panic、Hubs 的法線貼圖 stream 產生切線（單位長、和法線垂直）、水面遮蔽用 TEXCOORD_1、四個場景的欄位使用數字、在背景執行緒讀客廳。場景檔不存在時跳過。
