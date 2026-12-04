# yugodo-relay：讓網頁版聊天操作使用者電腦上的 Yugodo

claude.ai、chatgpt.com 這類網頁版的 AI 從雲端連過來，碰不到使用者電腦上的 `127.0.0.1`。這個資料夾是「做法 B：HIIIO 中繼」的原型（三種做法的比較見 `docs/one-sentence-everywhere.md`）。

```
使用者電腦                              中繼（worker/）                     網頁版 AI
yugodo-relay-agent ──WebSocket（往外連）──▶ /agent/<使用者>   ◀──HTTPS── /u/<使用者>/<連接器密碼>/mcp
      │                                  （每個使用者一個 Durable Object）
      └─▶ http://127.0.0.1:<埠>/mcp/<token>（Yugodo 的 MCP 伺服器，Streamable HTTP）
```

- 使用者電腦**不開任何對外的埠**，代理程式主動連出去。
- 中繼不懂 MCP，只把整個 HTTP 請求轉給代理、把回應送回來，所以跟 MCP 伺服器怎麼寫無關。
- 密碼只存 SHA-256；連接器密碼放在網址路徑裡（claude.ai「不登入」的連接器只能這樣帶）。之後可換成 OAuth。
- 代理只轉到 `127.0.0.1`／`localhost`，代理密碼從檔案讀，不放在命令列。

## 部署位置

- **正式網址**：`https://yugodo-relay.hiiiodigital.com`（HIIIO 的 Cloudflare 帳號）。一個產品一個中繼：別的產品要用，複製這份 worker、改 `name` 和 `routes` 的主機名稱再部署，彼此的限流和故障不互相影響。

### 重新部署

```powershell
cd tools\yugodo-relay\worker
npx wrangler whoami        # 確認登入的是哪個帳號；沒登入就 npx wrangler login（開瀏覽器登入）
npx wrangler deploy
node ..\test\e2e.mjs https://yugodo-relay.hiiiodigital.com   # 部署後一定要跑，23 項全過才算好
```

- Workers Logs（observability）刻意關掉：連接器密碼在網址路徑裡，開了就會被記下來。不要在正式環境開 `wrangler tail`，它也會印出網址。
- 用到 SQLite 版的 Durable Object（免費方案可用）。代理的 WebSocket 用 hibernation API，代理連著但沒人用時不計 duration。

## 介面

| 方法與路徑 | 說明 |
|---|---|
| `GET /health` | `{"ok":true}`，給監控和安裝腳本確認中繼活著 |
| `POST /register` | 回 `user`、`agentSecret`、`connectorSecret`、`mcpPath`。每個 IP 每小時 5 次、全站每小時 300 次，超過 429 |
| `GET /agent/<user>` | 代理的 WebSocket，`Authorization: Bearer <agentSecret>` |
| `POST`／`DELETE /u/<user>/<connectorSecret>/mcp` | 貼進連接器的網址，整包轉給代理。GET 回 405；代理沒連上 503；逾時 60 秒 504；同時超過 16 個請求 429；請求超過 1 MB 413、回應超過 4 MB 502 |
| `POST /u/<user>/rotate` | `Bearer <agentSecret>`，換新的連接器密碼，回新的 `mcpPath`，舊網址立刻失效（網址外流時用） |
| `POST /u/<user>/revoke` | `Bearer <agentSecret>`，刪掉這個使用者、斷開代理（解除安裝時用） |

## OAuth：大家共用一個固定網址（2026-12-04 起）

上目錄（Claude 連接器目錄、ChatGPT 應用程式目錄）時只能放一個網址，所以另外做了 OAuth：

- 連接器網址：`https://yugodo-relay.hiiiodigital.com/mcp`（每個人都一樣）。沒帶權杖時回 401，`WWW-Authenticate` 指向 `/.well-known/oauth-protected-resource/mcp`，聊天 App 會自己走 OAuth。
- 「登入」= 把聊天帳號連到某台電腦：授權頁請直播主在電腦上執行 `irm https://yugodo-relay.hiiiodigital.com/link.ps1 | iex`（沒裝 Yugodo 會先裝、開網頁版連線、印出 8 碼連結代碼），再把代碼輸入授權頁。代碼 10 分鐘內有效、只能用一次。舊的專屬連接器網址也可以貼在授權頁當證明。
- 程式在 `worker/src/oauth.ts`，`link.ps1` 的內容在 `worker/src/link.ps1.txt`。

| 方法與路徑 | 說明 |
|---|---|
| `GET /.well-known/oauth-protected-resource[/mcp]` | RFC 9728，`resource` 是 `<origin>/mcp` |
| `GET /.well-known/oauth-authorization-server`（也回 `openid-configuration`） | RFC 8414；PKCE 只收 S256；`client_id_metadata_document_supported: true` |
| `POST /oauth/register` | 動態註冊（RFC 7591）。回呼只收 https，或 localhost 的 http。每 IP 每小時 30 次 |
| `GET/POST /oauth/authorize` | 授權頁；POST 送連結代碼。每 IP 每小時 30 次嘗試 |
| `POST /oauth/token` | `authorization_code`、`refresh_token`。存取權杖 1 小時、更新權杖 90 天，每次更新都換新的 |
| `POST /u/<user>/link` | `Bearer <agentSecret>`，發一組連結代碼 |
| `POST`／`DELETE /mcp` | `Bearer <存取權杖>`，轉給那台電腦的代理 |
| `GET /link.ps1` | 給直播主貼的一行指令的內容 |
| `GET /logo.svg` | 512×512 正方形 logo，授權頁顯示（Gemini 要求同意頁有 logo） |
| `GET /.well-known/openai-apps-challenge` | ChatGPT 目錄的網域驗證值，來自 `[vars] OPENAI_APPS_CHALLENGE`，沒設回 404 |
| `GET /.well-known/google-connected-apps` | Gemini（Connected Apps）網域驗證 JSON，來自 `[vars] GOOGLE_CONNECTED_APPS`，沒設回 404 |

- loopback 回呼（`http://localhost`、`127.0.0.1`、`[::1]`）不比對埠（RFC 8252 §7.3，Claude Code 每次換埠）；其他回呼要完全一樣。
- 內建的 CIMD 用戶端（抓不到它的說明檔時用）：Claude、ChatGPT。
- 權杖格式 `<user>.<secret>`，Durable Object 只存 SHA-256。`revoke` 會一起刪掉所有權杖。
- 用戶端、連結代碼、授權碼放在 `Kv` Durable Object（一個鍵一個物件，到期自動刪）。
- 本機測試要加 `--var PUBLIC_URL:http://127.0.0.1:8787`：`wrangler dev` 在設了 routes 時會把請求網址報成正式網域，OAuth 中繼資料就會寫錯。正式環境不要設這個變數。
- 本機中繼是 http 時，`web-chat.ps1` 起的代理連不上（它只把 `https://` 換成 `wss://`），手動用 `ws://` 起代理。

## 安裝腳本要怎麼用

1. **只註冊一次**：`%LOCALAPPDATA%\Yugodo\relay.json` 不存在時才 `POST https://<中繼>/register`。把回應存進這個檔（`user`、`agentSecret`、`mcpPath`），另外把 `agentSecret` 單獨寫一份到 `%LOCALAPPDATA%\Yugodo\relay-agent-secret.txt` 給代理讀。這兩個檔只給目前的 Windows 使用者讀（`icacls` 移除繼承權限），不要放進 repo、日誌或命令列。
2. **啟動代理**（跟 yugodo 一起啟動、一起結束）：

   ```powershell
   yugodo-relay-agent.exe --relay wss://<中繼>/agent/<user> --secret-file "$env:LOCALAPPDATA\Yugodo\relay-agent-secret.txt" --local http://127.0.0.1:<MCP 埠>/mcp/<token>
   ```

   代理斷線會自己重連（1→30 秒退避），每 30 秒送一次 ping 保持連線。
3. **印出連接器網址** `https://<中繼><mcpPath>`，並告訴使用者：
   - claude.ai：Settings → Connectors → Add custom connector，貼上網址。
   - ChatGPT：Settings → Apps & Connectors → Advanced 開啟 Developer mode，再 Create 一個連接器貼上網址（驗證選 No authentication）。
   - 這個網址等於鑰匙，不要給別人看；外流了就叫 `rotate` 換一個。
4. **解除安裝**：叫 `revoke`，再刪掉這兩個檔。

加連接器是使用者帳號的設定，安裝腳本只印網址，不替使用者加。

## 檔案

| 位置 | 內容 |
|---|---|
| `worker/` | Cloudflare Worker＋Durable Object（TypeScript）。`npx wrangler dev --local` 在本機跑 |
| `agent/` | `yugodo-relay-agent.exe`（Rust），要跟 yugodo 一起放進安裝包 |
| `test/mock-mcp.mjs` | 測試用的假 MCP 伺服器，正式的 MCP 伺服器合併前先用它測 |
| `test/e2e.mjs` | 端對端測試：自動起 mock MCP 和代理，跑註冊、轉送、401／405／413／503、換密碼、撤銷（加 `--rate-limit` 再測限流）。只印 PASS／FAIL，不印密碼 |

## 本機測試（不會對外開放）

```powershell
cd tools\yugodo-relay\worker; npm install; npx wrangler dev --local --port 8787 --ip 127.0.0.1 --var PUBLIC_URL:http://127.0.0.1:8787
node tools\yugodo-relay\test\mock-mcp.mjs 8790 testtoken
curl.exe -X POST http://127.0.0.1:8787/register      # 回 user、agentSecret、mcpPath
tools\yugodo-relay\agent\target\release\yugodo-relay-agent.exe --relay ws://127.0.0.1:8787/agent/<user> --secret-file <存 agentSecret 的檔> --local http://127.0.0.1:8790/mcp/testtoken
# 接著對 http://127.0.0.1:8787<mcpPath> POST MCP 的 initialize / tools/list / tools/call
```

或直接 `node tools\yugodo-relay\test\e2e.mjs http://127.0.0.1:8787 --rate-limit`（要先 `cargo build --release` 代理、開著 `wrangler dev`）。

## 還沒做的

- 換到 HIIIO 自己網域的網址（見上面「部署位置」），並確認用的是 HIIIO 的 Cloudflare 帳號。
- 接上正式的 MCP 伺服器（`install-mcp-config` 分支），並讓安裝腳本照上面的步驟自動註冊、啟動代理、印出網址。
- 真的在 claude.ai／ChatGPT 加連接器實測（要使用者自己加）。
- `/register` 目前只靠 IP 限流；量大或被濫用時再加 Turnstile。
- 重開機後 MCP HTTP 和代理不會自己起來，要再跑一次 `web-chat.ps1`（或 `link.ps1`）。
- Streamable HTTP 的長連線 GET 事件串流不支援（回 405，規格允許）；回應是整段轉送，不是邊收邊送。
