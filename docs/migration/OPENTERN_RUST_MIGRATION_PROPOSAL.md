# Joseph 遷移提案：Opentern 工作流程、Rust 全端與 MIT

狀態：提案｜基準日期：2026-12-04｜範圍：行情、終端、腳本、MCP、執行引擎、SDK、部署與測試

- [實作進度](#實作進度)
- [決策摘要](#決策摘要)
- [TradeX 替換清單](#tradex-替換清單)
- [Rust 架構與既有設計模式](#rust-架構與既有設計模式)
- [行情設計與商品矩陣](#行情設計與商品矩陣)
- [保留 K 線連續性修正](#保留-k-線連續性修正)
- [Opentern 介面與功能對照](#opentern-介面與功能對照)
- [完整鍵盤快捷鍵](#完整鍵盤快捷鍵)
- [市場熱力圖](#市場熱力圖)
- [Rust 與 Python 腳本 SDK](#rust-與-python-腳本-sdk)
- [102 個 Rust 內建指標](#102-個-rust-內建指標)
- [實作順序與交付](#實作順序與交付)
- [Unit、integration 與 system 測試](#測試計畫)
- [MIT 發布條件](#mit-發布條件)
- [第一個實作 PR](#第一個實作-pr)

## 實作進度

截至 2026-12-07，階段 0 到 4 的工程大致完成；階段 5 已有 Rust 服務、
venue 與券商 adapter，完成切換演練，並解決演練找到的切換阻礙；階段 6 已在 Linux、macOS 與
Windows 建置、執行與更新。各階段的發布驗收都還沒完成：需要維護者決定、
憑證與同資料的視覺對照；[切換演練](CUTOVER_REHEARSAL.md#gaps)仍列出的
缺口見下文。

- 階段 0：逐檔權利審查完成，維護者已於 2026-12-05 核准 MIT 權利鏈；TradeX
  快照、署名與 notices 已移除，兩個有歸屬的 adapter 已 clean-room 重寫；123
  個繪圖工具 ID 都有遷移對照。`tools/rehearsal` 以公開行情與匿名租戶建立
  類正式資料集，並記錄第一批效能基準與容忍值。
- 階段 1–2：Rust 行情透過 venue router 提供 Binance、Bybit、OKX、Coinbase、
  Kraken、Hyperliquid（含 HIP-3，ID 為 `hyperliquid:perp:{dex}/{COIN}`）、
  Bitget、MEXC、Lighter、Deriv，以及 Fugle、TWSE／TPEx、Alpaca、
  Treasury／FRED，並保留 K 線連續性規則；Binance、Bybit、Hyperliquid 有即時
  L2 order book。8 個加密市場的 REST 與 WebSocket 已於 2026-12-04 實測。
- 階段 3：Terminal 使用 Rust keymap（73 個 action）；`market-store` 與 Rust
  `/v1` API、多頻道串流已對齊 Python goldens；第一個 Leptos／Wasm Terminal
  殼層已能顯示圖表、指標、繪圖與市場總覽。Rust Market 另有 DEMO venue、
  `/v1/venues`、`/metrics` 與腳本 API（catalog、執行、策略啟用、訊號、掃描），
  並已移植警示工作、訂閱與全部通知管道（webhook、Telegram、LINE、e-mail、
  WhatsApp、Web Push，可與 Python 互相接手待送通知）、租戶腳本與 Docker
  runner、Wasm catalog 腳本、NDJSON 批次串流、批次 patch 與結果快取、由短週期
  合成的時間框、秒級 K 線、近期視窗記憶體快取、catalog 更新，以及兩個 Market
  服務的九個 venue order book 與含買賣價的快照。Rust Market 在 PostgreSQL 上
  達到所有效能容忍值。Alpaca 與 Fugle 的實際憑證測試中，Python 與 Rust 回傳的
  69,007 根 K 線完全相同。尚缺 Bitget、MEXC、Lighter 的秒級 K 線，Bitget、
  Deriv、MEXC、Lighter 的 Rust catalog，以及 Deriv 的 order book。
- 階段 4：`joseph-indicators` 實作 102 個基準指標加 `correlation`；Python 透過
  `joseph_indicators` 呼叫同一份實作；Rust 腳本在 Wasmtime 沙箱執行四種角色；
  `market-mcp` 以相同 schema 提供 71 個 MCP 工具。
- 階段 5：`execution-core` 與 `execution-engine` 讓 PAPER、SHADOW 端到端運作，
  與 Python 互讀資料庫與 vault。Binance、Bitget、MEXC、Hyperliquid、Lighter
  與 IBKR、永豐（SinoPac）、國泰（Cathay）的 adapter 已移植，LIVE 沿用
  Python 的同一組閘門。HTTP 行情 gateway、跨程序單一寫入鎖與 PostgreSQL
  測試已完成；69 個跨服務案例（含同時 SIGKILL 兩個服務的當機復原案例）在
  Python／Rust Market 與 Execution 的所有組合上全數通過。切換演練在兩種資料庫上
  把資料 Python → Rust → Python 往返且無差異。PAPER 與 SHADOW 狀態已寫入資料庫，
  兩個服務重啟後都能還原部位、掛單與現金；演練重跑時部位不符與拒單皆為 0。
  PostgreSQL 是所有 Compose 堆疊的預設資料庫（SQLite 僅供開發），
  `make compose-up-rust` 啟動完整的 Rust 堆疊，`tools/sqlite_to_postgres.py`
  可搬移既有資料。尚待券商模擬帳戶實測（需要券商憑證）。
- 階段 6：`terminal-desktop`（Tauri）提供系統匣、單一實例、`joseph://` 連結、
  OS keychain、簽章更新與回滾、LAN 交接和預設關閉的 agent bridge；Linux 的
  `.deb` 與 AppImage、macOS 的 `.dmg`／`.app`（ad hoc 簽章）與 Windows 的
  `.msi` 已在 GitHub 執行器上建置，並通過 keychain、啟動與更新／回滾測試。
  維護者決定不做 OS 程式碼簽章（macOS 維持 ad hoc 簽章，Windows 安裝檔不簽章）；
  尚待離線更新金鑰。

維護者已於 2026-12-05 核可權利鏈，repository 自此改為 MIT；先前標記的
AGPL 版本仍適用 AGPL。主要待辦：各憑證來源的實測、OANDA／Yahoo／Upstox／IBKR 等後續市場、Rust 券商與交易所下單
adapter、PostgreSQL 實測、正式環境切換與回滾演練、各平台桌面驗收及
OpenTern 視覺對照。
[逐項驗收紀錄](OPENTERN_RUST_BASELINE.md#acceptance-by-stage) ·
[本機與部署設定](RUST_WORKSPACE.md) · [權利審查](RIGHTS_REVIEW.md)

## 決策摘要

以 Opentern v0.3.15 的介面和功能為基準，將 Joseph 的 production
程式遷入 Rust workspace。行情由 Rust 直接接資料供應商，終端由 Rust 編譯成
WebAssembly，繼續在瀏覽器提供 Joseph 的多人工作區。維持 Terminal、
Market、Execution 三個主要部署單元及各自的模組化單體、六角架構與依賴
方向。熱力圖為第一批要做到視覺與操作一致的功能。

分兩個發布里程碑。**第一個里程碑**替換全部 TradeX 來源、繪圖橋接和
發行內容，完成檔案級權利審核後，才將合格的新版發行物標示為 MIT。
**第二個里程碑**把平台服務、執行引擎、內建腳本和終端移到 Rust。
使用者腳本只有 Indicator、Alert、Strategy、Filter 四種角色，每種都可用
Rust 或 Python 開發。Rust 核心可以獨立部署，需要執行 Python 腳本的部署
啟用正式支援的隔離 Python worker。兩個里程碑各有發行與驗收條件。

| 決策 | 落地方式 |
| --- | --- |
| 架構 | 先在既有 ports、composition roots、feature manifests 與版本化合約內替換實作。保留既有資料責任與部署邊界。 |
| Opentern 整合 | 固定上游 Rust commit，移植已確認授權的邏輯或依行為規格重寫。逐檔記錄來源、修改與 notices。 |
| 終端 | 以 Opentern 的版面、元件、主題及互動做一比一視覺驗收。Joseph 的登入、分享、租戶、交易與 DEMO 沿用同一套介面元件。 |
| 行情 | 將 Opentern 的 provider、行情總覽與市場能力移植到 Joseph 既有 ports，保留事件時間、修訂、行情來源、權限及 K 線連續性。 |
| Rust 範圍 | 第一方核心與內建分析功能採 Rust，Python SDK 與隔離 worker 為長期支援的擴充接口。第三方專有 broker gateway 依獨立部署與授權審查處理。 |
| 腳本 | 維護者於 2026-12-07 改變決定：以原生 Rust 實作 Pine Script v5/v6 引擎，移植 Opentern `crates/pine` 及其所需的 `series`、`engine`、`core` 部分，並補齊 TradingView v6 reference 的全部 built-in 與所有 Pine 使用情境；Rust 與 Python Market 共用同一個 crate（Python 經 PyO3）。原有 Rust/Python 四種腳本角色保留。見 [Pine 引擎與 Opentern 對等](PINE_AND_OPENTERN_PARITY.md)。 |
| 完整功能基準 | 以固定版 Opentern 的 102 個內建指標和完整快捷鍵表逐項驗收。指標在 Joseph 原生以 Rust 實作，快捷鍵同時覆蓋預設、重新綁定與各面板的按鍵。 |
| 終端範圍 | 以同一套 Rust/Wasm 終端交付瀏覽器。Linux、macOS、Windows 安裝包與本機接合功能列有獨立交付階段。 |

## 原始碼依據

| 專案 | 固定版本 | 交叉檢查範圍 |
| --- | --- | --- |
| Joseph | `8c0becbd7282c9d59188c0b035e31a3f6a23002c` | 全工作區盤點、Graphify 結構圖及更新、現行服務啟動與 API、market ports、繪圖和工作區、scripts/MCP、OMS/風控、測試、部署及授權。 |
| TradeX | `f8532c31af5060ee4dbafcce11fef0ea8f984aeb` | 鎖定的本地快照，105 個受雜湊驗證的檔案。對照 feed plugins、hub、瀏覽器 bundles 的 notices，及 Joseph 導入 commit `f446765` 的變更。 |
| Opentern v0.3.15 | `12741375f6ca9f59fde9e1cfdec3ac49f13a300d` | 盤點全部 763 個追蹤檔，掃描 661 個文字檔。逐域查閱 Rust crates、Python SDK、網站、README、release notes、fixtures、測試及授權。功能以固定 source 的可執行路徑為準。 |

審閱以原始碼、測試和設定為依據，涵蓋三個專案的版本控制樹。Joseph
架構補查以 `528c9ca2944ad93af50dccd249ec689f00fc328c` 的 Code Review Graph
和現行 ADR、composition roots 與相依檢查為依據。
依賴、快取、媒體、編譯產物與 secrets 以盤點為主。供應商端點、帳號權限、
效能與實際交易行為在實作階段以測試驗證。Joseph 的文件有版本落差，
例如舊的 licensing report 仍稱 root 為 MIT，應以現行
[根授權](../../LICENSE)、[NOTICE](../../NOTICE) 與發行設定為準。
[Joseph 架構](../architecture/INDEX.md) · [TradeX 整合紀錄](../TRADEX_INTEGRATION.md) ·
TradeX 快照清單（`528c9ca:joseph-terminal/third_party/tradex/UPSTREAM.json`）·
[TradeX 固定原始碼](https://github.com/saifullahshafin/open-source-tradingview/tree/f8532c31af5060ee4dbafcce11fef0ea8f984aeb) ·
[Opentern 網站][ot-site] · [Opentern 固定原始碼][ot-src]

## TradeX 替換清單

| 目前的落點 | 替換工作 | 可驗收結果 |
| --- | --- | --- |
| `joseph-terminal/third_party/tradex/` | 退役上游快照、其中的 Vela、Vela-pinets、PineTS、其他 vendored assets 及 `upstream-check.mjs`。由 MIT 移植來源清單接替版本追蹤。 | 新 source archive、靜態輸出與容器層都無 TradeX 內容。舊發行版仍能取得對應 source 和 notices。 |
| `market_data/adapters/public_sources.py`、`deriv.py` | 兩個檔案皆標示 AGPL、具有 TradeX 歸屬。對照 Opentern 的 Binance、Bybit、OKX、Coinbase、Kraken adapters。Deriv 依官方介面獨立重寫，MEXC 移植 Joseph 已確認來源的實作，衍生 fixtures 重新建立。 | 原有 instrument ID 與網路語意可核對。每個已上線的來源都有可驗收替代。缺項須先在規格與發布決策中明列。 |
| `market_data/adapters/{factory,base}.py`、`bootstrap.py`、合約、行情測試 | 追查導入 commit 及後續重構。對 `public_sources` 的 venue 註冊、預設值、provider-specific 條件、測試與 fixture 分別記錄處置。原有 Binance/MEXC 等 adapter 的可重用部分也核對來源。 | 編譯與部署組態只接替代入口。合法保留的獨立 Joseph 邏輯有來源紀錄。 |
| `packages/drawing-tools/src/reference/`、`packages/drawing-tools/package.json`、`pnpm-lock.yaml` | 移除 `lightweight-charts-drawing@0.6.2` 及橋接。這個 npm 套件本身是 MIT，移除是為了完成繪圖替換。追查 `drawing-toolbar`、`drawing-favorites`、`reference-settings`、schema 與互動測試。 | 可讀舊 `reference.*` 資料。Rust 重建的常用工具可編輯，遺留工具可保留及匯出。 |
| 終端 footer、`/notices`、`LICENSE`、`NOTICE`、各 manifest、README、現行授權報告 | 待來源審核完成後，更新整體授權與現存第三方歸屬。留下歷史文件，清楚標記適用版本。 | UI、source、容器上的授權可互相對應。 |
| `joseph-terminal/Dockerfile`、market Dockerfile、Compose、`.github/workflows/{ci-cd,security}.yml` | 移除 snapshot 複製與 AGPL 專用檢查，更新 OCI SPDX labels。清理 `.github/codeql/config.yml`、`.gitleaks.toml`、`.gitattributes` 及 lint/format/dependency-cruiser 的快照例外。 | CI 以新發行物 SBOM、來源清單、容器層、前端輸出、lockfile 及 notices 為準。 |

導入 commit 同時修改 Python scripts、MCP、heatmap 和共用 contracts。
逐檔用導入前的 Git 歷史、原始作者與內容比對確認來源，尤其留意後來更名
或搬移的檔案。對未能確認的部分，從允許來源和自己撰寫的行為規格重做，
並保留審查紀錄。Lightweight Charts 5.x 與 TradeX 繪圖套件有各自的
授權，過渡期若繼續出貨 Apache-2.0 的 Lightweight Charts，隨發行物保留
其授權及 attribution。
[原整合說明](../TRADEX_INTEGRATION.md#license-and-source) ·
[終端第三方 notices](../../joseph-terminal/docs/THIRD_PARTY_NOTICES.md)

## Rust 架構與既有設計模式

延續 Joseph 的三個主要部署單元。Cargo crate 是編譯和測試邊界，
bounded contexts 依既有責任放在各單元內。Script worker 維持獨立的
隔離執行邊界，Market 負責排程、授權、版本與結果。桌面封裝共用
Terminal 的應用層和 HTTP/WS 合約。
[架構索引](../architecture/INDEX.md) · [六角架構 ADR](../adr/0001-modular-monolith-hexagonal.md)

```mermaid
flowchart LR
    T["瀏覽器 · Rust/Wasm Terminal"] -->|"REST / WebSocket"| M["Market · Axum/Tokio"]
    T -->|"既有 execution API"| E["Execution · Axum/Tokio"]
    P["市場資料供應商"] -->|"由 Market adapters 接入"| M
    M -->|"隔離、版本化的 job 協定"| W["Rust / Wasm worker"]
    M -->|"同一 job 協定"| Y["選用的 Python worker"]
    M -->|"受認證的策略訊號"| E
    E -->|"風控 → OMS → 私有 adapter"| B["券商與交易所"]
    M --> D[("Market DB / trade archive")]
    E --> X[("Execution DB / vault")]
```

| 提案中的 crate 或 binary | 輸入與輸出 | 現有對應 |
| --- | --- | --- |
| `contracts`、`market-core`、`market-feeds` | 從 JSON Schema、fixture 和 API spec 驗證 Rust 模型。行情 core 負責 identity、交易日曆、OHLCV、coverage、事件合併及轉換。feed crate 實作供應商 port。 | `packages/contracts`、Market `domain`、`market_data/{app,adapters}` |
| `market-engine` | Axum REST/WS、單一行情協調層、租戶權限、scripts、篩選、訊號、警報、MCP、儲存與 metrics。 | Market `bootstrap.py`、`api`、`scripts`、`mcp`、`alerts`、`signals` |
| `chart-core`、`terminal-web` | Rust viewport、圖表 transform、繪圖、replay、workspace reducer。Leptos/Wasm 實作 Web shell、DOM controls 及 Canvas 2D renderer。Web 前端發送既有請求並消費行情事件。 | `chart-core`、`drawing-core`、`terminal-shell`、`apps/web` |
| `execution-core`、`execution-engine` | Rust Domain/Risk/OMS、private adapters、vault、audit、交易 reconcile、REST/WS。資料與金鑰獨立於 Market。 | `joseph_execution/{domain,risk,oms,reconciliation,adapters,api}` |
| `script-core`、`script-sdk`、`script-runner`、`candles-client` | Rust 分析與回測核心、四種角色的 Rust SDK、隔離 job runtime 與 Python SDK 接合。行情 CLI/SDK 維持 candles API 契約，提供批次、分頁、錯誤及資料輸出。 | `joseph_script`、`script-runner`、`joseph-candles` |

| 既有設計模式 | Rust 遷移約束與驗收 |
| --- | --- |
| Hexagonal ports/adapters、依賴注入、composition root | 入口 adapter 呼叫 application use case。application 依賴 domain 與 ports，provider、repository、clock、HTTP/WS、broker 及通知 adapters 由各 binary 的 composition root 組裝。把 Rust API 和資料庫序列化留在邊界。domain 可獨立編譯與測試。 |
| 行情上游與 capability 驅動 | 使用 MarketDataPort、catalog、FeedRouter 與 provider capabilities。熱圖、策略、指標、screener 和告警消費 Market contracts，行情 core 維持上游，UI 與腳本無法直接呼叫 provider。DEMO 注入既有 mock/replay port。 |
| Terminal feature registry、ChartPort 與 Command | 用 manifest/FeatureContext 註冊能力、slots 和依賴，deactivate 釋放資源。Opentern renderer 放在 chart adapter，heatmap 是 feature。繪圖/工作區沿用 command、undo/redo、schema migrations 及舊物件保留。Browser build 檢查 feature 到 private services 的禁止依賴。 |
| 事件、Repository 與 transactional outbox | 保留 domain events、confirmed bar revisions、activation checkpoints、outbox 去重與重試。同用途由既有 repository port 管理資料所有權與 transaction。維持 SQLite/PostgreSQL 資料相容、各服務獨立 schema/ownership。 |
| Market/Execution 信任邊界與 OMS 狀態機 | 瀏覽器走版本化 HTTP/WS；Market 在受認證的訊號契約送資料；Execution 獨自掌握真實交易憑證、Risk Gateway 與執行 port。每個有交易效果的入口都從不可變 OrderIntent 到風控、OMS 再到 venue adapter，測未知 ACK、重複、reconcile、kill switch 與 reduce-only。 |

CI 將現有 `import-linter` 與 `dependency-cruiser` 的規則移植到 Rust
依賴檢查。使用 Cargo metadata 加 module/visibility 測試阻止 framework、
storage、UI 及 private adapter 反向進入 domain。跨服務測試比對
HTTP/WS/MCP 合約、現有 deployment wiring 和各服務分別回滾的路徑。
若有具體需求需要改變 deployment、資料所有權、port 或依賴方向，在
對應 ADR 說明原因、影響、相容遷移與回滾，再做變更。
[信任邊界 ADR](../adr/0002-public-private-trust-boundary.md) ·
[終端 manifest ADR](../adr/0007-feature-manifests-and-migration.md) ·
[行情 capability ADR](../adr/0008-capability-negotiation.md)

workspace 起步先建立用得到的 crates。候選基礎是 Tokio、Axum、Serde、
reqwest/rustls、WebSocket client、SQLx、`tracing`、`prost`。
以既有 decimal string 當 wire contract。先用真實精度邊界測試
`rust_decimal` 能否涵蓋 tick、qty、fee 與衍生運算，再決定採它或可覆蓋範圍的
decimal 實作。SQLite 為第一個持久層驗收目標，PostgreSQL 也納入測試矩陣。
Web 採 Leptos 與 Rust 驅動的 Canvas。先用同資料並排驗證 egui 參考畫面
的 DPR、字體排版、指標拖曳和大圖，
再依 profile 判斷是否需要 GPU。保留 HTML/CSS 與 Wasm 工具鏈生成的瀏覽器
載入碼。市場域禁止依賴 UI、HTTP framework 和 broker adapters。
[Leptos 技術文件](https://docs.rs/leptos/latest/leptos/)

## 行情設計與商品矩陣

Opentern 的 `Provider` 介面包含 `natives`、`latest`、`since`、
`before` 和 `stream`。`hub.rs` 管理歷史、即時訊息、快取、訂閱、重連、
分頁及重採樣。`expr.rs` 以共通時間對齊多腿商品，可供比較、自訂指數、
即時公式報價共用。Joseph 在既有 `MarketDataPort` 下面加入 adapters，
沿用 `FeedRouter`、store、quote router 和事件輸出。Rust 移植需明確轉換
Opentern 的浮點價格與時間為 Joseph 的 decimal 與 UTC 毫秒語意，並保存
原始來源精度、volume 單位、confirmed/revision、coverage 和交易日座標。
[Opentern Provider][ot-provider] · [Opentern Hub][ot-hub] ·
[Joseph 行情 port](../../joseph-market-engine/src/joseph/market_data/app/ports.py)

| 階段與市場 | Opentern 原始碼與規格 | Joseph 交付 |
| --- | --- | --- |
| 首批：Binance、Bybit、OKX、Coinbase、Kraken 現貨；Binance、Bybit、OKX 永續 | `binance.rs`、`bybit.rs`、`okx.rs`、`coinbase.rs`、`kraken.rs`。有 REST 歷史、WS 或依 provider 的即時更新、capabilities、交易對 catalog。永續另有 funding 與商品識別。 | 用 Joseph portfolio/WS contract 接入並保住既有 perps、RWA、Bybit inverse/dated、archives、秒線、舊 ID。按 provider/market/type 標明支援的 WS、polling、歷史與衍生資料。 |
| 首批：Hyperliquid 與 live L2 | `hyperliquid.rs` 支援含股票、指數、外匯、商品參照的永續、funding 與公開深度。`book/` 處理 snapshot、delta、重連和 tape。 | 共用行情訂閱，把成交量、order-book sequence、out-of-sync 與 stale 狀態送給 order-flow UI。以每個 book adapter 及商品類型驗證，提供 Joseph 原有 snapshot 相容。 |
| 保留 Joseph：MEXC、Bitget、Lighter、Deriv、台股、利率 | 既有市場有獨立產品和介面。此 porting 項不假設 Opentern 提供同一路徑。 | 移植 MEXC Protobuf、Bitget、Lighter、TWSE/TPEx 官方及 Fugle、Treasury/FRED、Alpaca IEX 與既有 archive。Deriv 依官方規格重寫，保留 reference quote 與缺少 exchange volume 語意。既有 Coinbase 稀疏、Kraken 歷史上限、PAXG 與 XAUUSD 分類均回歸。 |
| 第二批：美國、印度、巴西股票/ETF 與全球指數 | `yahoo.rs`、`feeds.rs`、`upstox.rs`、`alpaca.rs`、`ibkr.rs`、`core/src/{b3,b3_list,calendar}.rs`。有 NYSE/Nasdaq、NSE/BSE、B3；全球股指、VIX/India VIX/MOVE/DXY、US yields。 | 依選用及資料權限接 Yahoo、Alpaca、Upstox 或 IBKR，標明延遲、常規盤與 EXT。維持既有股票/ETF 的識別與配息/拆分查證，B3 有獨立 listing/calendar，週期支援按實際資料宣告。 |
| 第二批：外匯、商品、美國指數期貨與利率 | `yahoo.rs`、`oanda.rs`、`nyfed.rs`。Yahoo delayed 與 OANDA；前月 E-mini S&P、Nasdaq、Dow、Russell 及商品，New York Fed EFFR 與目標區間。 | 主連/前月、單月與參考價格分型；保留 rollover、無量、夜盤、假日、來源延遲。有 EFFR 歷史與目標區間、標註 New York Fed 來源及條款。 |
| 第二批：成分、基本面、事件與標誌 | `overview.rs`、`fundamentals.rs`、`earnings.rs`、`logos.rs`、`core/src/{calendar,venue_days}.rs`。成分、分組、P/E、EV/EBITDA、成長、利潤率、收益日曆、news、logo 和 15 個交易地日曆；含印度特殊交易時段。 | 透過 Market 已有 provider/授權界面供熱力圖、screener、custom indices、watchlist、calendar、news、agent 使用。遵循授權與時區，各 provider 標明資料缺漏及更新時間。 |
| 第三批：公式商品、custom indices、合成資料 | `expr.rs`、`indices.rs`、`resample.rs` 支援行情時點對齊、合成比率、分段權重和 rebalance。 | 走 Market 分析序列 API；時間對齊、缺腿覆蓋與除零有獨立測試。公式與自訂指數會上圖、告警與篩選，具有分析型別與資料 provenance。 |

依供應商的採用與資料權利審查設定啟用條件。Opentern 個人本機取得的
資料，需另核對 Joseph hosted display、回測、CSV、快取、agent 和資料
再分發的條件。具備無鍵或延遲來源的產品仍逐 provider 標示資料新鮮度。
[Opentern 市場與限制][ot-data] · [Joseph 市場資料範圍](../MARKET_DATA_SCOPE.md)

### 行情契約與資料品質

1. **商品與來源。** 保留現有 `{venue}:{market_type}:{venue_market_id}`
   字串。新增市場前同步更新 Python 過渡驗證、Rust serde、JSON Schema 與
   舊終端的 validators。新增 market type/asset class/calendar 或 permission
   欄位前盤點舊 client 對 enum 的行為，透過 feature negotiation 或版本化
   contract 曝光。以 catalog mapping 解析 `BINANCE:BTCUSDT`、
   `CME_MINI:ES1!`、`HYPERLIQUID:kPEPEUSDC.P` 等 Opentern alias。`InstrumentId` 與 provider、provider
   symbol、session、price basis 分欄，交易仍須有明確 broker mapping。
2. **REST、WS 與訂閱。** `list_instruments`、`history`、
   `subscribe_bars`、`watch_quotes`、`capabilities` 走共用 port，
   depth、funding、trades、archive、sparse coverage 走擴充能力。維持
   `/v1/instruments`、`/v1/candles`、`/v1/market/snapshot`、
   `/v1/market/orderbook`、`/v1/stream/market` 的既有契約。
   V1 暫以現行預設 feed 提供既有產品。額外來源的選擇用向後相容欄位或
   版本化合約。舊客戶端需能處理 `snapshot_required` 並依序 refetch、
   resubscribe。
3. **序列與恢復。** 同一商品、provider、週期、時段、price basis、傳輸
   模式、授權範圍內共用連線。首屏以 snapshot 水位加暫存 live updates
   串接。依 bar 開始時間及來源 revision 去重、拒絕過時事件。退避
   加 jitter、照 `Retry-After` 限流，斷線後回補缺口再恢復品質狀態。
   任務有取消、背壓、queue 上限和慢客戶端重同步。最後一個訂閱者離開
   後釋放。watchlist 的 quotes 與各圖的 candle 訂閱分開。
4. **時間與價格。** 內部用 UTC 毫秒、原始事件時間、接收時間和
   exchange-local trading date。自訂週期以能整除的 native bar 或 trades
   聚合，遇夜盤、午休、DST、假日、提早收盤、ETH/RTH 要正確對齊。
   既有 `RAW/SPLIT/ALL` 和 basis epoch 隔離 cache，新源記錄 adjustment
   種類。無量以 capability 和可選欄位呈現，相容舊規格時明示缺量。
   歷史不足回傳 coverage 與可恢復錯誤。歷史及延遲 feed 只在滿足既有
   策略最終性與 freshness 規則時可作輸入，執行價採交易系統確認的來源。
5. **資料權利。** 每個 provider 列開發、個人部署、hosted display、
   export、非展示用途與轉授權許可。快取、行情 WS、CSV、MCP、replay
   及 screener 都依相同 entitlement 檢查。Yahoo、Upstox、OANDA、IBKR、Alpaca、New York Fed、
   指數成分來源和各交易所先以授權及可維護性為啟用條件。帳密/金鑰透過
   backend secret store 與 redaction 管理。供應商的限制同時反映在
   開發 fixture、匯出、保留期間及用戶介面。
   [CME 資訊政策](https://www.cmegroup.com/market-data/license-data/information-policies.html) ·
   [Yahoo API 條款](https://legal.yahoo.com/us/en/yahoo/terms/product-atos/apitnc/index.html) ·
   [Opentern 對行情授權的說明][ot-readme]

### 保留 K 線連續性修正

既有的公司行動還原、價格基準刷新與缺 bar 回補是行情和圖表切換的
必要條件。Rust 可以直接移植或重做，但須通過對應的舊案例與差異測試。
先判斷中斷的原因，再選處理方式。

| 中斷原因 | 要保留的行為 |
| --- | --- |
| 台股拆分、反分割、除權息或其他公司行動 | Fugle 歷史日線採確認的還原值。分鐘 OHLC 以同商品、同交易日的「還原日收盤 ÷ 原始日收盤」調整，再聚合成小時、週、月等所需週期。調整保留來源的價格精度與原始成交量、成交額。保留 `JOSEPH_FUGLE_ADJUSTED_DAILY` 設定的現有意義，涵蓋所有支援的歷史週期。 |
| 美股拆分或還原歷史混入原始收盤成交 | Alpaca 依同 feed 的 raw/split 日線因子正規化歷史 OHLC，歷史股數乘反向因子。將重啟後讀回的秒線與歷史 closing prints 先調整再合併，保留適用 feed 與提早收盤的收盤成交規則。以交易所日期判斷當期與歷史，當期原始報價、成交明細和交易價格維持原始價格。 |
| Yahoo 只還原部分歷史所致的假跳空 | 另外驗收 Opentern 0.3.15 的 `split_adjust`、`partial_adjustment` 案例，包含 TRENT、CONCOR、GPIL、MOTILALOFS 的年初接縫。移植其候選區間辨識後，以供應商 split/bonus 事件與同來源的 raw/adjusted 價格證據確認因子和影響範圍。證據不足時回報異常範圍，保留資料及來源。防止重複還原、真實跳空或單日壞點誤判。 |
| 新公司行動或供應商修訂，造成前後頁價格基準不一致 | 延續 `price_adjustment`、`price_adjustment_epoch_ms`、`price_adjustment_refresh_after_ms`。沿用每 15 分鐘檢查近期 30 天因子的策略，首次基準背景載入。因子未變時沿用 cache 和 epoch，變動或讀取失敗時使受影響的還原快取失效。跨刷新邊界的讀取在新 epoch 重試。圖表自動重取先前載入範圍，拒絕過期回應，使用同一來源和同一基準的結果替換舊頁，並刷新對應指標。 |
| 市場開盤期間確實漏 K，或 WS 中斷、重啟、推播游標過期 | 按交易日曆與來源的 coverage 判斷哪段已收線且未覆蓋。從同源 archive、REST、trades 或重新訂閱取得可證明的資料，依時間與 revision 合併。修復有請求與分頁上限，無進展時回報未覆蓋區間。保留 `snapshot_required` 重取、首段歷史 timeout 與 Retry UI、WS 退避及重連後回補。 |
| 休市、無成交或真實跳空 | 使用交易日曆區分休市與資料故障。對證明已讀完整的稀疏區間，保留「無成交」語意。真實跳空與無法回補的缺口保留。可由 UI 壓縮休市時段，但禁止合成 OHLC、線性補點或靠價格跳動猜測拆分因子。 |

Fugle 或 Alpaca 缺少、錯配、未確認的還原依據要顯示資料錯誤，
禁止把原始值接到還原歷史。新增行情來源也要明示調整方式與缺口回補能力。
盤中與歷史混用時須沿用相同的圖表價格基準政策。以有來源證據的市場資料
與現有合約作為驗收基準，包括實際出現過的 0050 拆分，以及收盤成交造成
的假跳空。真實行情因供需造成的跳空應原樣顯示。
[現有還原與修復規格](../MARKET_DATA_SCOPE.md#corporate-action-price-basis) ·
[行情修復與價格基準](../../joseph-market-engine/src/joseph/market_data/app/service.py) ·
[現有圖表重取與分頁](../../joseph-terminal/apps/web/src/shell/chart-pane.tsx) ·
[Opentern Yahoo 公司行動實作][ot-yahoo]

## Opentern 介面與功能對照

以固定版的 **應用程式**為一比一目標。工作區列、上側工具列、左繪圖列、
右側工具欄、底部頁籤、圖表、彈窗、尺寸、間距、文字、主題、hover、拖曳、
快捷鍵、焦點與過場都使用同一組畫面及操作基準。網站用來定位畫面，實際
desktop widgets 和截圖用來定規格。相同 fixture／DPR／viewport／語系下
比較每個面板的幾何、顏色、字型與狀態。一致性檢查逐頁保存截圖與差異。
Joseph 專有登入、分享、租戶、策略部署和交易權限用同套元件呈現。
雙語腳本選單依本提案改成 Rust/Python。原始碼與素材可重用的範圍以各自
授權為準，品牌及第三方標誌需單獨核對。
[Opentern 畫面與功能][ot-site] · [Opentern UI 規範][ot-ui] · [Opentern shell][ot-shell]

| 功能 | 固定版原始碼 | Joseph 的交付 |
| --- | --- | --- |
| 工作區、版面與頂欄 | `workspaces.rs`、`shell.rs`、`multi.rs`、`layouts.rs`、`keys.rs` | 工作區 tab 新增、複製、命名、排序、關閉、復原、快捷切換。只啟用目前工作區。每版面至多八張、splitter、同步商品/週期/十字線/時間、單圖放大、命名版面。頂欄搜尋、常用週期與 bars style、內建指標、alert、replay、撤銷重做、匯出、畫面狹窄時收合。 |
| 價格圖、軸與重播 | `chart/{style,transform,scale,replay,ui}.rs` | Candles、Hollow、OHLC Bars、Line、Line with Markers、Step、Area、Baseline、Columns、High-Low、Heikin Ashi、Renko、Line Break、Kagi、Point & Figure。任意 interval、歷史分頁、自訂樣式、log/percent/locked scale、僅 fit 價格、多腿及同軸/異軸比較、日曆跳轉、日期區間與逐根 replay。保存 viewport、各圖指標、templates 和畫面截圖。 |
| 繪圖與交易規劃 | `chart/{draw,drawing_ui}.rs`、`drawbar.rs`、`favbar.rs` | 以 `Tool` registry 全量核對。包含 crosshair、eraser、zoom、quick measure、線/ray/通道、Fib levels/extensions/time zones、Pitchfork、路徑、幾何、ABCD、頭肩、Elliott、Long/Short sizing、價格/時間區間、brush/highlighter、text/callout、price labels、箭頭、AVWAP、固定/錨定 Volume Profile、regression。含磁吸、座標精確輸入、沿線或框內文字、群選、鎖定、隱藏、拖曳、複製樣式、選用保留模板文字、物件樹和歷史。 |
| 右側 widgets | `side.rs`、`watchlists.rs`、`objects.rs`、`dom/`、`notes.rs`、`alerts.rs`、`claude/` | Watchlist 的分組、搜尋、排序、快速加星、狀態與盤前/後。Hotlists、Notifications、News、Calendar/earnings、Object Tree/Data Window、Order Flow 和 Agent 保留版面及對應操作。symbol search 支援 ticker、名稱、別名、錯字/詞序、公式、自訂指數、價與當日變動。 |
| 市場總覽與三類熱圖 | `overview.rs`、`indices.rs`、`lab.rs` | 市場總覽產業 treemap、自訂指數與成分 treemap、策略參數最佳化矩陣是三個獨立畫面。第一批做到市場總覽一致，後續照各自的資料與配色語意移植。見[市場熱力圖](#市場熱力圖)。 |
| Screener | `screener.rs` | 以 watchlist 或 presets/universe 掃描，欄位排序、績效週期、多指標與可設定 plot 欄位、above/below 與 crossed above/below 條件、編輯、掃描中重試與取消。保留 Joseph Filter 的布林/資料不足契約與租戶隔離。 |
| Indices 與 Seasonality | `indices.rs`、`seasonal.rs`、`series/src/profile.rs` | 自訂指數以 float-cap、full-cap 或等權、基值 1000、4/1 和 10/1 或手動再平衡，調整 divisor 防假跳。個別及跨指數 Compare、估值/成長/利潤率、RSI/MA、成分表及 treemap。Seasonality 提供年月表、全年度及平均、漲跌次數、年份滑桿、每日累計線圖與 hover。 |
| 指標與 Script Editor | `series/src/{builtins,ta,study,drawings,profile}.rs`、`editor.rs`、`scripting.rs` | 依固定版本 registry 逐個交付 README 所列的 102 內建指標與其 defaults、parameters、線型、levels、樣式和 templates。包含 Volume Profile 各系列、Auto Fib、Zig Zag、Ichimoku、SuperTrend、MACD、Pivot Points。Editor 提供 explorer、tab、語法高亮、診斷、儲存、執行、加到圖表、console，input 分組、可互動時間/價格點和 Data Window，以 Rust、Python 四角色交付。 |
| Strategy Report | `strategy.rs`、`equity.rs`、`engine/src/{broker,report}.rs` | Overview、Performance、Trades analysis、Risk/performance ratios、List of trades、Properties。含 equity/drawdown、進出場 markers、逐單跳至圖表、CSV；撮合順序、佣金滑價、pyramiding、保證金、訂單生命週期、指標與計算觸發有數值 fixtures。 |
| Strategy Lab | `lab.rs`、`engine/src/quant/` | Grid/Random/Bayesian 優化、參數設定、排序、參數熱力圖、walk-forward train/OOS、Monte Carlo、watchlist portfolio backtest、seed、風險與結果匯出。以受限工作與取消 API 接 Joseph Job 執行。 |
| Paper Trading 與 Order Flow | `paper.rs`、`dom/`、`engine/src/paper.rs`、`data/src/book/` | 多個模擬帳戶、market/limit/stop/stop-limit/trailing/bracket、cash/position/order/fill/history、掛單價格線、拖曳調整、depth ladder 下單/撤單/減倉和持久化；接 Joseph Paper/OMS 及交易風控。即時深度呈現價格、數量、累計、成交、失同步與 reconnect。 |
| 告警與提醒 | `alerts.rs`、`daemon.rs`、`watcher.rs`、`engine/src/alerts.rs` | 價格、線、plot、script event 的條件、頻率、預覽、歷史與可拖曳線和價格標籤。通知、音效、webhook、Telegram、email、背景及重啟後延續，由 Joseph 的告警持久化/投遞負責。 |
| Agent 與 MCP | `claude/{agent,process,codex,acp,tools,markets,control}.rs` | 同位置的聊天、Claude Code/Codex/Antigravity 接合、選用登入/帳號、聊天紀錄、附件、工具進度、用量、停止與確認。透過 Joseph 的租戶及 MCP 集中授權，讀圖、取行情、畫線、設警報、操作導航、篩選與建立/回測 Rust 或 Python 策略。CLI 登入與本機檔案由本機接合管理。 |
| 外觀、設定、可攜與更新 | `theme.rs`、`widgets.rs`、`settings.rs`、`i18n.rs`、`onboarding.rs`、`transfer.rs`、`updater.rs`、`core/src/{db,transfer,handoff,update}.rs` | 六對 12 主題、明暗切換、9 字型、原有 10 語系配合 Joseph 語系、主題專屬圖表色。資料來源、時區、數字格式、logo、folders、shortcuts、startup/onboarding、離線 DEMO、What's New。篩選選項的匯入/匯出、JSON templates 及加密 LAN handoff 以同語意實作；桌面交付含 OS keychain、Linux/macOS/Windows 封裝、校驗、經同意更新與 app lifecycle。 |

### 2026-12-21/22 交付更新

本波交付了上表所列的以下項目（產品 Terminal； commit 證據見
[遷移基準](OPENTERN_RUST_BASELINE.md#acceptance-by-stage)與
[功能狀態](../FEATURE_STATUS.md)）：

- **價格圖**：六個變體樣式（hollow candles、line with markers、step
  line、baseline、columns、high-low，`ed2d3170`）與三個真實轉換
  （Kagi、Line Break、Point & Figure，`ae2d9646`）加入圖表選單——連同
  既有的 candles、bars、line、area、Heikin-Ashi 與 Renko，本列列出的
  15 個樣式已全部實作；逐樣式設定（baseline 位準、三個轉換參數與
  Renko 磚塊尺寸）進入圖表設定（`20a4a0f4`）。
- **右側 widgets**：新聞與情緒 widget（`3d39233e`）、order-flow 深度
  ladder（`74f269ec`；tick 分組與 value/coin 切換未含於本切片）與
  watchlist 旗標、盤前/盤後 session 徽章（`495304be`）。
- **Strategy Lab**：walk-forward——fold 與 train-share 控制、verdict
  banner、robustness score、fold 平均與 OOS 對 buy-and-hold 比較
  grid（`b9a17cb8`）。
- **指標與 Script Editor**：`correlation` 的 peer-symbol 路徑端對端
  驗證（`477712ba`）；tenant `/v1/scripts` 接受 Rust 原始碼，建置沙盒
  以離線單次工作目錄編譯（`35c9e6ed`）；editor 的 Rust 語言分支與
  engine 的 `rust_enabled` 旗標（`dfc11ee4`）。

### 2026-12-22 第二波交付更新

parity mission 之後的另一個計畫落地（commit 證據見
[功能狀態](../FEATURE_STATUS.md)）：

- **Agent 與 MCP**：桌面 agent 接合從一次性 bridge 成長為完整聊天
  堆疊——Tier-1 狀態面板（`192cdf90`）、Tier-2 對話面板（`a550f277`、
  `27341b42`、`67a63a28`）與 Tier-3 ACP 核准：每條 shell 一條長駐
  `hermes acp` server 承載所有 chat，核准卡片、fail-closed 加固
  （24 個對抗測試，實機驗證於 hermes v1.0.8；`9e406ba4`、
  `d0b5506b`、`aed4e4db`）、session 結束時清卡（`c2f8add8`）與
  rail 待核准徽章（`75e88d63`）。三個後端——Claude Code、Codex 與
  可選 profile 的 Hermes（`efb7a49d`、`7dfe3212`）。C4（chat 內的
  targeted ops）依決策延後，待交易領域輸入。
- **語系（i18n Waves 0–5）**：`@joseph/i18n` 基礎（i18next、英文
  原文即 key、頂欄 locale picker，`fc3b0198`）到 shell、features、
  packages 與 keymap render sites 的萃取波次；型錄約 3,000 keys，
  en 與 zh-TW 由 audit 測試強制 parity。zh-TW 值為機器翻譯草稿，
  待人工審查（安全關鍵 keys 優先）；資料標籤（引擎文字、交易所
  名、匯出報表模型詞彙）依設計保留英文原文。
- **基本面（E3，雙堆疊）**：`market_get_fundamentals` 與
  `GET /v1/fundamentals`——Rust feeds 重用 Yahoo cookie+crumb
  client、六小時 serve-then-refresh 快取、誠實降級
  （`66512ef7`）；Python proxy 與 117-tool MCP 目錄（`9b01240d`）。
- **沙盒 guest lockfile**：deterministic lockfile template 內建於
  script-runner，guest 建置一律 `--locked --offline`，yanked pin
  不再能困住只有快取的 CI runner（`512bc566`、`2a67d731`）；
  serde 1.0.229（yanked）→ 1.0.230 根除（`856905ab`、`67651769`）。
- **TA-Lib PR #45**：外部貢獻者的 parity cases 已採納——每個指標
  parity case 現在也以相同容差在 `ta-lib` crate 內重跑
  （`ab46d1f1`）。

此表按固定版的畫面、路由、功能 registry 與原始碼建立驗收面。交付逐條
標記 binding、測試與上線資格。上游的 Pine 由原生 Rust 引擎交付；Luau、JS/TS 語言執行器以
本提案的 Rust/Python 四角色交付對應功能。原生功能納入桌面階段，Joseph
瀏覽器版沿用現有登入、分享和租戶能力。
[Opentern 功能總覽][ot-readme] · [原始碼 crate 清單][ot-crates] ·
[內建指標來源][ot-builtins] · [Opentern 發行紀錄][ot-changelog]

### 完整鍵盤快捷鍵

以固定版 `Action::all()`、`Tool::shortcut()` 加各畫面的按鍵處理
作為驗收基準。可設定的清單共 73 個 action，包含 33 個視圖/工作區操作
和 40 個工具。工具中 31 個有預設鍵、9 個預設空白；游標的 Esc 屬情境
按鍵。快捷鍵沿用 Terminal 的 feature manifest、command 與 focus
context。Windows/Linux 顯示 Ctrl，macOS 對應 Cmd。
[預設鍵與重綁程式][ot-keys] · [繪圖工具預設鍵][ot-draw-keys] ·
[固定與情境按鍵][ot-app-keys]

| 範圍 | 必須覆蓋的鍵與動作 |
| --- | --- |
| 一般與價格軸 | `Alt+A` 建告警、`Alt+R` 重設視圖、`Alt+S` 截圖、`Alt+W` 加自選、`Alt+M` 市場總覽、`Shift+F` 全螢幕、`Ctrl+Z` 撤銷、`Ctrl+Y` 重做、`Ctrl+Alt+H` 隱藏繪圖。價格軸 `Alt+L/P/U` 對應 log/percent/auto。保留 `Ctrl+Shift+Z` 重做備用鍵的優先順序。 |
| 工作區、版面、圖表 | `Ctrl+Tab`／`Ctrl+Shift+Tab` 切下個／上個工作區；`Ctrl+T`、`Ctrl+W`、`Ctrl+Shift+T` 新增、關閉、重開；`Alt+1…9` 跳指定工作區。 `Alt+PageDown/PageUp` 切版面。 `Alt+←/→/↑/↓` 移動 active chart，`Alt+Enter` 放大或復原。 |
| 繪圖預設 | `Alt+T/H/V/C/F` 依序為趨勢線、水平線、垂直線、十字線、Fib 回撤。 `Alt+Shift+` 搭配 `R/E/Z/M/Y/X/W/H/C/F/K/P/I/L/S/Q/D/J/O/B/T/U/N/V/G/A`，依序為矩形、橡皮擦、區段縮放、測量、射線、延伸線、箭頭、水平射線、平行通道、Fib 延伸、Pitchfork、路徑、三角形、做多、做空、價格區間、日期區間、日期價格區間、橢圓、筆刷、文字、向上箭頭、向下箭頭、Anchored VWAP、固定區間 Volume Profile、Anchored Volume Profile。 |
| 可綁定的其餘工具 | Regression Trend、Flat Top/Bottom、Fib Time Zone、ABCD、Head & Shoulders、Elliott Impulse、Highlighter、Callout、Price Label。照上游保持初始空白，設定頁可逐一綁定並重設。 |
| 圖表、搜尋與對話框 | 圖表有焦點時打字搜尋、數字開週期、`/` 開指標、`←/→` 逐根平移、`Delete/Backspace` 刪所選繪圖、`Esc` 取消、`Shift+拖曳` 快速測量。搜尋中 `Tab/Shift+Tab` 切分類、`↑/↓` 選結果、`Enter` 開圖、`Shift+Enter` 加自選。保留 Esc 關閉/退層、選擇器的方向鍵及 Enter 提交。 |
| Script Editor | `Ctrl+Enter` 執行、`Ctrl+S` 儲存、`Ctrl+W` 關閉未修改的 script tab、`Ctrl+B` 切側欄、`Ctrl+/` 註解切換；`Tab/Shift+Tab` 縮排、`Enter` 延續縮排。檔案樹支援上下左右、`Home/End`、`Enter`、`F2`、`Delete`、`Esc` 與剪貼簿操作。 |
| Agent 與設定 | Agent 輸入 `Enter` 送出、`Shift+Enter` 換行、`Ctrl+V` 貼圖。確認提示按 `1/2/3` 依實際可用選項，尊重確認權限。設定頁提供記錄按鍵、儲存、取消、清除、重設、衝突提示；進入記錄狀態時 `Esc` 取消、`Delete` 清除。 |

設定檔以穩定 action ID 儲存 override，支援 Opentern chord 字串及未綁定值。
選單、工具列和 tooltip 由同一 Keymap 顯示實際按鍵。文字輸入、IME 組字、
對話框、指標定位、編輯器和快捷鍵錄製依焦點優先，按鍵至多觸發一個
action。瀏覽器或 OS 保留的按鍵（例如 Ctrl/Cmd+T 或 Ctrl+Tab）在桌面
app 驗原本按鍵，Web 顯示該平台可用快捷鍵與替代方式。同一 action 仍可
透過設定或介面完成。CI 對每個 action 比對預設值、overrides、保存重載、
解除綁定與衝突優先序，並以鍵盤驗證完整工作區、畫線、編輯器、Agent、
熱圖、搜尋和對話框流程。
[編輯器按鍵][ot-editor-keys] · [商品搜尋按鍵][ot-symbol-keys] ·
[快捷鍵設計紀錄][ot-chart-notes]

## 市場熱力圖

第一個 UI 驗收以 Opentern `overview.webp` 和固定版本程式的相同 fixture
截圖為準。頂欄中 grid 左側的 treemap 按鈕和 `Alt+M` 啟閉總覽。熱圖
佔據 chart 與 bottom panel 的區域，保留右欄、watchlist 及 agent。
市場選擇（US Markets / Indian Markets / Crypto）、universe、週期、色階
和 sector header 依參考畫面定位。Settings 疊開時保留目前總覽狀態。
從搜尋、watchlist 或 tile 開商品時回到對應圖表。
[固定版熱圖畫面][ot-map-shot] · [View 原始碼][ot-overview-ui] · [市場設計紀錄][ot-markets]

| 規格 | Joseph 驗收 |
| --- | --- |
| Universe 與資料責任 | 首批 S&P 500、NIFTY 500、Binance 可交易 USDT 市場依 24h quote volume 排名的 Top 150，排除 stable、wrapped/staked、槓桿/下架商品按來源核對。保留 Joseph 既有股票、ETF、加密資料集。使用同一份 heatmap catalog 與原有租戶/資料授權，完整來源名稱、時間戳、幣別和 precision 可查。 |
| 報酬率 | 1D、1W、1M、3M、6M、YTD、1Y。美股 1D 用常規盤相對上個交易日，盤前/盤後價獨立 badge 與 hover。印度市場要驗特殊交易日，crypto 1D 以 UTC 開盤價計、面積仍用滾動 24h 交易額。較長期間取基準時點以前最近已知收盤，YTD 基準取上年底；欠缺足夠歷史呈灰與不可用，正負色相與 Opentern 一致。色階依週期飽和上限為 ±3%、±6%、±10%、±20%、±25%、±30%、±30%。 |
| 視覺與操作 | 先按 sector 總權重做 squarify，再在每組排成分。股票按市值、crypto 按 quote volume。市值覆蓋不足時明示等權，少量缺值依上游的最小可知權重規則。sector 標題顯示加權報酬及 zoom；小 sector 落於下方 overflow，尺寸保留可讀。tile 按尺寸切換 logo/ticker/百分比，hover 顯示價、走勢縮圖、產業、大小與漲跌。Esc 先退出 sector，再退出總覽。 |
| 更新、錯誤與一致性 | 開啟時初次載入，參照全盤 180 秒、交易時段輕量報價 30 秒、錯誤後 30 秒再試。以共享快取、request 合併、取消與 provider 限額處理租戶流量。市場切換後舊 responses 不覆蓋現況；保留最後已知板並明示 stale。與 watchlist/chart 使用相同 source、盤別、價基準及 trade date。 |
| 資料模型、指數與 MCP | Market 負責 membership、returns、snapshot 和 quote delta。Terminal feature 使用資料契約和共用 treemap renderer；保持現有 heatmap API，必要的 hover series、session 和 source 欄位經版本化擴增。以同 renderer 支援自訂指數的成分及指數總覽；Strategy Lab optimizer 使用分離的參數矩陣。MCP 可授權讀板、開關、切市場/週期/sector 和開圖。 |

熱圖上線須有 unit（分組、面積、排序、色階、時間基準與缺值）、
integration（成分刷新、報價更新、復權事件、資料來源失敗、entitlement）
及 system（瀏覽器與桌面截圖對照、sector zoom、Esc、點 tile 開圖、盤前分流、
切市場與重試）三層測試。覆蓋正常視窗、最窄視窗、亮暗主題和 500 tiles
負載。另以同一資料集驗證圖表、watchlist 和總覽的可比報酬率。
[Opentern 熱圖資料原始碼][ot-overview-data] · [Opentern UI 驗收 driver][ot-drive] ·
[現有 Joseph 熱力圖與 API](../HEATMAPS.md)

**繪圖資料遷移。** 先列出 Joseph 86 個 `reference.*` kind 到 Rust
tool 的對照。幾何、hit-test 與 handles 等價的項目使用穩定別名；無等價
項目保留完整 opaque payload，在物件樹標記相容狀態並可匯出。校對
instrument migration、anchor time/price、image/table、同圖多物件、樣式、
favourites、撤銷及 v1/v2 工作區。表格、圖片和其他既有可編輯工具須重建
或取得明確降級決策。以既有 schema 匯入和可逆匯出優先。格式升級用
copy-on-write，備份原始 bytes，保存未知版本和欄位，重複匯入可驗證一致。
[工作區 importer](../../joseph-terminal/packages/terminal-shell/src/persistence.ts) ·
[繪圖橋接](../../joseph-terminal/packages/drawing-tools/src/reference/index.ts)

**MCP 與交易。** 維持 Joseph MCP 的 tool schema、session、租戶、scope、
明確 user confirmation 及對應 HTTP API，選用能通過現有客戶端互通測試的
官方 Rust SDK 與協定版本。Market 保留受認證的 signal export。Execution
依序移植 paper/shadow、風控與 OMS，再遷 live adapters。保存 intent/preview、
kill switch、reduce-only、idempotency、outbox、未知 ACK reconciliation、
partial fills、audit chain、短期 arming/step-up、vault 金鑰與帳號隔離。
新行情產品以分析模式交付。對接 IBKR / SinoPac / Lighter 先驗證獨立授權
與 Rust 直連或官方介面。必需的非 Rust 運行元件明列為相容例外；需等功能
替代或產品裁決後才可宣告該路徑完成 Rust 化。Cathay 維持既有拒絕模式。
[信任邊界 ADR](../adr/0002-public-private-trust-boundary.md) ·
[風控 ADR](../adr/0006-mandatory-risk-gateway.md) · [Broker 現況](../BROKERS.md)

## Rust 與 Python 腳本 SDK

四種角色在 Rust 以 public traits 定義，在 Python 以現有
`joseph_script` abstract base classes 提供。兩者共用型別契約、輸入與
輸出語意。每個可執行腳本註冊一種角色與一種語言。共用函式使用 Rust
crate 或 Python module，既有 Python Library 依賴在 loader 裡轉接為
helper，腳本目錄、新增表單與執行 API 只列四種角色。
[現有 Python SDK](../../joseph-market-engine/src/joseph_script/__init__.py) ·
[腳本版本與策略 ADR](../adr/0010-python-strategy-scripts.md) ·
[指標 ADR](../adr/0011-indicators-are-joseph-script-classes.md)

| 角色 | Rust trait 與 Python ABC | 允許的輸出 |
| --- | --- | --- |
| Indicator | `Indicator`，以 `on_bar` 接收時間序列、圖表與唯讀行情 context。 | 具名數值序列、pane、overlay、繪圖物件與表格。 |
| Alert | `Alert`，以 `on_bar` 接收事件時間、行情、名字與條件設定。 | 具名條件與告警事件。由主程序處理頻率限制、去重、quiet hours 與通知。 |
| Strategy | `Strategy`，以 `on_bar` 接收行情、position、order/fill 與策略狀態；新增的 fill 或 tick hooks 經版本化能力宣告。 | 模擬或部署用的 entry/exit/cancel 意圖、繪圖、回測結果。真實訂單經原有風控與 OMS。 |
| Filter | `Filter`，用 `matches` 對單一商品回傳一次判定。主程序負責批次掃描。 | 匹配、不匹配或資料不足。支援結果排序/篩選欄位與可選診斷。 |

### 將功能落到 Rust 核心

把 Opentern 固定版本實際支援的功能與公開語言文件中描述的分析能力列為
逐項交付清單。所有已列項目都對應 Rust 模組、雙語 SDK 入口、fixture 和
預期結果。公開文件只作行為規格，公式、程式碼、內建範例與素材均追蹤
授權來源。通用語言功能由 Rust 和 Python 本身提供，例如區域變數、流程控制、
函式、泛型、enum、struct/class、method、list/array、map 與 matrix。
平台專屬能力如下。

| 功能族 | Rust 實作與雙語接口 |
| --- | --- |
| 執行模型與序列 | 歷史逐根、warmup、即時暫定值、confirmed 更新與 rollback、跨 bar 持久狀態、同 bar 重算狀態、序列索引、缺值與 gaps。建立 checkpoint/restore 行為供 replay 與增量計算使用。回放、暫定圖表與策略 activation 採明確不同的時間視圖。 |
| 型別與輸入 | 共用 typed parameters、defaults、合法範圍、選項、分群、顯示 metadata。涵蓋布林、數值、文字、顏色、時間、週期、商品、session 與 source series。UI 表單、CLI、HTTP 與 MCP 以同一份 schema 驗證。 |
| 數值與內建分析 | 實作 `ta` 類指標、rolling/window、數學、統計、線性代數、文字、時間、顏色及 OHLCV transform。核對 Opentern 內建指標與策略清單，包含 102 項內建中的 Volume Profile 家族、Zig Zag、Auto Fib、Ichimoku、SuperTrend、Pivot Points 與回歸。每個 built-in 使用 Rust 並有可追溯的 golden values。 |
| 跨商品、跨週期與外部資料 | 支援 HTF/LTF、intrabar、跨商品、交易日曆、股息/拆股、可取得的基本面/經濟資料、非標準圖表衍生序列與快照。由 Market 依 provider entitlement 供應，區分 point-in-time、發布延遲與 adjusted basis。各資料類別列供應商與 fixture。 |
| 繪圖及圖表輸出 | 具型別的 plots、水平線、color/background、shape、candle/bar、fill、labels、lines、boxes、polylines、tables、overlay 與 pane。提供物件建立、修改、刪除、可見性、物件上限和圖表時間/價格座標。 |
| Alerts、篩選與策略 | Rust 核心提供 crossing、狀態轉換、排程/節流、事件輸出、篩選 universe、批次與取消。策略回測覆蓋 market/limit/stop/stop-limit、進出場、分批出場、cancel/replace、bracket、trailing、pyramiding、部位 sizing、佣金/滑價、equity/drawdown、訂單/fill 與報表。OHLC 和 intrabar 撮合都明列假設。 |
| 開發、資源與套件 | 發布雙語四角色範本、版本化依賴清單、可重現構建、source/diagnostics、logs、profiling、取消與資源配額。外部套件按 profile 管理，附來源及授權。 |

策略、篩選與通知使用同一決策時間的可得資料。暫定圖表可更新目前 bar
並在重算時還原狀態。若提供可回看、會重繪的圖表研究視圖，結果帶明確
標記，且在資料契約上與 alert、filter qualification、回測、activation、
OMS 分開。這是保留研究能力與維持決策可驗證性的實作方式。
[執行模型規格](https://www.tradingview.com/pine-script-docs/language/execution-model/) ·
[跨週期與外部資料規格](https://www.tradingview.com/pine-script-docs/concepts/other-timeframes-and-data/) ·
[策略模擬規格](https://www.tradingview.com/pine-script-docs/concepts/strategies/)

### 102 個 Rust 內建指標

完整移植 Opentern v0.3.15 的 102 個原生 registry 項目，全部在 Joseph
以 Rust 實作並以 `Indicator` 註冊。Python SDK 可呼叫同一 Rust 能力。
這 102 個是功能驗收清單，Joseph 既有額外指標依原契約保留。另將上游用
腳本額外提供的 Correlation Coefficient 以 Rust 重做，獨立驗收跨商品、
同週期對齊與 Pearson 結果。
[固定版本內建 registry][ot-builtins] · [指標驗證紀錄][ot-indicators] ·
[額外指標登錄][ot-bundled]

| Rust 來源模組 | 數量 | 必須實作的 indicator IDs |
| --- | ---: | --- |
| `ma.rs` | 16 | `alma`、`dema`、`ema`、`ema_cross`、`hamming`、`hma`、`kama`、`lsma`、`ma_channel`、`ma_cross`、`mcginley`、`sma`、`smma`、`tema`、`vwma`、`wma` |
| `bands.rs` | 6 | `bb`、`bbpb`、`bbw`、`dc`、`env`、`kc` |
| `trend.rs` | 13 | `adx`、`alligator`、`aroon`、`chop`、`dmi`、`dpo`、`ichimoku`、`mass`、`psar`、`supertrend`、`trix`、`vortex`、`vwap` |
| `osc.rs` | 22 | `ao`、`atr`、`bbp`、`bop`、`cci`、`cmo`、`coppock`、`efi`、`fisher`、`hv`、`kst`、`macd`、`mom`、`ppo`、`roc`、`rsi`、`stdev`、`stoch`、`stochrsi`、`tsi`、`uo`、`willr` |
| `volume.rs` | 8 | `ad`、`cmf`、`eom`、`mfi`、`obv`、`pvt`、`volume`、`vosc` |
| `wave2.rs` | 28 | `adr`、`chaikin_osc`、`chop_zone`、`ckstop`、`crsi`、`fractals`、`kvo`、`ma_ribbon`、`majority_rule`、`median`、`moon`、`net_volume`、`pivots_hl`、`rci`、`rci_ribbon`、`rvgi`、`rvi`、`sessions`、`smi`、`smi_ergodic`、`smi_ergodic_osc`、`stderr`、`stderr_bands`、`trend_strength`、`twap`、`volatility_stop`、`volume_24h`、`woodies_cci` |
| `drawn.rs` | 5 | `auto_fib`、`auto_fib_ext`、`linreg_channel`、`pivots_std`、`zigzag` |
| `charted.rs` | 4 | `seasonality`、`vap`、`vpsv`、`vpvr` |

每個 ID 都要有 Rust 來源、預設值與輸入 schema、pane/overlay、系列名稱、
單位、畫法、色線、levels、fills、offset、warmup 和缺資料策略。
Volume Profile 驗價格桶、POC 和 value area；Zig Zag、Auto Fib、
Pivot Points 與 regression 驗 pivot/anchor、線段及輸出物件；Seasonality
驗日曆對齊，visible-range 類驗 viewport 更新。現有 Joseph 與新項目
重疊時以版本及 alias 保留既有 workspace、templates、指標引用和告警。

以取得授權的公開公式、獨立案例或經允許的數值匯出做 golden tests。
上游標為待核對的指標須補驗證。Unit tests 每項驗數值、warmup、null、
zero/flat series 與適用的 session/volume/調整基準；integration tests
比對逐根、批次、增量、重啟、修訂及 Rust／Python 呼叫同一 Rust 結果。
System tests 驗 102 個均可搜尋、加入圖表、套模板、存還原 workspace，
對圖形指標做截圖及物件座標驗收。CI 比對固定 ID 集合的差集與重複值，
特例另驗 identity 與資料來源。內建計算、fixtures 和 source 檢視只交付
可授權的 Rust 來源及資料。

### 執行、API 與舊 Python 工作區

1. **一套運算語意。** Rust 核心負責 market snapshot、決策時鐘、歷史取樣、
   內建分析、圖形指令驗證、回測撮合及用量計算。Rust SDK 直接接
   sandbox host ABI，Python SDK 將同一能力封裝為既有 context 方法和
   新增的版本化方法，透過有界、可批次的 host calls 取得共用結果。
   既有 `on_bar` 預設照原合約在收線後呼叫，`Filter.matches` 保留
   `bool` 與 `Unavailable`。新增即時或回測 hooks 由腳本版本明確選用。
   腳本可以在各自語言寫自訂演算法。對等測試驗相同規則及輸出契約。
2. **依版本選擇語言。** `script_id`、version、`source_hash`、
   `role`、`language`、SDK/ABI 版本與依賴內容決定如何執行。script run、
   scan、alert job、studies、MCP 和 activation 引用同一個版本。
   在現有 `/v1/scripts` 與衍生 API 支援 Rust/Python，舊請求與既有資料
   缺 `language` 時解析為 Python，保留已儲存的 version/hash 與
   activation binding。把語言、運算核心版本、依賴與資料
   basis 納入快取與 job identity。新語言或 SDK 變更建立新版本；
   deployment binding 由使用者明確切換。Rust runtime 重用同一個
   tenant、權限、節流與審計流程。
3. **雙 runtime 長期並存。** Rust guest 由固定工具鏈、離線鎖定依賴和
   隔離 build job 產出 Wasm，以 Wasmtime 或等價沙箱執行。
   Python worker 延續隔離程序/容器與既有 ABC、module import、
   plugin catalog、runner pool、cache 和 activations。兩種路徑都要限制
   CPU、時間、記憶體、輸出、網路、檔案與資料存取。worker 失敗時
   提供可操作的錯誤，保留設定和已儲存資料。支援 Rust/Python 腳本在同一
   工作區同時運行，也支援只有 Rust worker 的部署。

### 移除清單與完成定義

- 移除 TradeX 的 PineTS/Vela-pinets（JavaScript 執行器）。Pine Script
  改由 Joseph 自己的原生 Rust 引擎提供（2026-12-07 決定），不使用 TradeX
  或任何 JavaScript Pine 執行器。Luau、JavaScript、TypeScript 的腳本宿主
  依四角色雙語設計以 Rust/Python 的功能替代。
- 腳本 API、編輯器與 MCP 接受 Pine、Rust 與 Python。Pine 的範例、
  fixtures 與文件只放通用、與內建指標同類的內容。
- CI 從 source、lockfiles、SBOM、容器層與靜態輸出驗證 TradeX 移除結果。
  能力表中每個功能項目需有對應驗收結果。提案與歷史紀錄保留 2026-12-07
  決定變更的稽核依據。

## 實作順序與交付

每個階段的驗收都包含對應的 unit、integration 和 system tests。開始階段前
使用固定 checkout、匿名資料庫和帶版本的 fixtures 建 baseline。每個 PR 附
變更的 contract、來源紀錄、測試證據與回滾操作。

| 階段 | 變更與前置條件 | 合併或上線條件 |
| --- | --- | --- |
| 0. 基準與來源審查 | 固定本提案的三個 commit，核對 `f446765` 前後 source 和 authorship。列舊版端點、商品、資料庫、工作區、繪圖與腳本清單。把 fixture oracle 追溯到 Joseph 可用來源、官方規格或允許的 Opentern 檔案，以功能項目對應 Rust/Python SDK 與測試。 | 合約/行為 baseline、功能清單、測試總表、逐檔權利表和遷移 fixture 齊備。確認必須維持可編輯的繪圖種類、broker 及腳本行為。 |
| 1. 首個 Rust 垂直切片 | 建 Cargo workspace、contracts、Market ports 與 composition root。實作 Binance spot/perp 歷史及 WS，先以 Opentern fixture 測試市場總覽 UI，串接已授權的三個板。 | 原有 app → port → adapter 邊界與三服務拓樸通過相依檢查。同 fixture 的新舊 API 合約一致。熱力圖畫面、zoom、hover、切盤及開圖有測試。 |
| 2. 替換 TradeX 與首批行情 | 完成首批 feed matrix、Rust 繪圖和工作區遷移，拆除 TradeX 引用、衍生內容與打包例外。既有 Market API 可暫用經審核的 Python 服務轉送 Rust feed 結果。圖表功能可先由 Rust/Wasm 元件嵌入舊 terminal。 | 逐在用功能有新路徑或已批准且可匯出的降級。歷史和訂閱比對通過，舊版 Python 四角色可照原設定運行。完成本文件 MIT 發布條件後才能出新版 MIT。 |
| 3. Rust Market 與 Opentern 終端流程 | 切換 REST/WS、DB、熱圖、選股、研究/警報、工作區與完整 Keymap。新增權利已確認的第二批及第三批市場。逐步替換 Next 主路徑。 | 既有 DEMO/production read-only、tenant、workspace、MCP、告警與回放全流程通過。73 個可設定 action 和情境按鍵都有測試，受瀏覽器限制的按鍵有對應替代方式。新市場逐來源驗收。Node build/runtime 從 production 交付移除。 |
| 4. Rust 腳本核心、雙語 SDK 與 MCP | 交付 Rust 分析、回測、視覺、通知及篩選核心、Rust traits 和 Python ABC 的雙 runtime。在 Rust 交付全數 102 個基準內建指標及另列的 Correlation Coefficient。遷移快取與 activation。發布 candles Rust client / CLI，保留 NumPy 的 Python client。遷移 MCP stdio/Streamable HTTP 及 connection 管理。 | 102 個 ID 逐項有原生 Rust 實作、數值 fixture 及圖表驗收。四種角色 × 兩種語言皆通過腳本全路徑測試。既有 Python 腳本版本和結果保持可追溯。MCP 權限、取消、錯誤、重連及能力協商通過。 |
| 5. Rust Execution 與全端切換 | 以同 API 接入風控、OMS、vault、broker 和 private feeds。用 shadow read 與 paper 驗證既有執行，逐 account 切主。由 Rust 系統測試 harness 接手 Python `system-tests` 的 production stack 回歸。 | Mock、paper 和核准的 sandbox 通過才逐 venue 開啟。平台核心以 Rust 發行，驗收 Rust worker profile 及啟用隔離 Python worker 的 profile。以發行清單追蹤外部 broker 依賴。 |
| 6. Opentern 桌面功能驗收 | 共用終端工作區、UI、ChartPort 與資料契約，接 Linux/macOS/Windows 安裝、OS keychain、選用本機 agent 接合、tray/background workflow、LAN handoff、檔案方向的匯入匯出及受控更新。 | 各平台可安裝、升級、回退。桌面和瀏覽器版在同 viewport、語系、字型與資料上通過畫面對照，桌面鍵盤流程使用同 Opentern 的預設按鍵與平台修飾鍵。副作用按租戶或本機使用者授權驗收。 |

### 資料切換與回滾

1. 從 production 備份建立匿名副本，記錄 SQLite/PostgreSQL schema、
   原始 ID、tenant、`source`/basis、告警 outbox、script version/hash、
   activation checkpoints、OMS sequence、account vault envelope 和
   audit chain head。可重跑的遷移按 table/key 統計數量與內容校驗。
2. Shadow 行情從同一允許來源比對相同 session、timeframe、basis 的
   closed bars、coverage、latest freshness、修訂及 API 延遲。Shadow
   execution 只讀資料及對歷史事件算結果，account 的實際 order writer
   維持唯一，市場 feed 與 browser 可按 cohort 切流量。
3. 以 dual-read、單一 writer 和向後可讀 schema 優先。切換 execution
   前暫停新增曝險，排空可安全完成的 outbox，保留未知 ACK 讓新主
   reconcile。檢查 open orders、positions、idempotency keys 和 audit
   head 後移交寫權。重新取得權限後才允許新單。
4. 回滾觸發點包括合約不符，未解釋的行情缺口或基準混合，重複 signal/
   order，audit 或 tenant 隔離異常。對不可逆的新 schema，先凍結寫入，
   從 checkpoint 匯回切換後的已確認事件並核對交易所現況再切回。以舊
   AGPL 發行物回滾時，使用該發行物的原有授權、notices 和對應 source。

每個有公司行動或缺口修復的 provider，以及接收其資料的新版圖表，
都要在切流量前通過 K 線連續性回歸。修正若要改寫，先用同一批有證據
的輸入比對現行與新版在折算前後的 OHLC、成交量、時間戳、coverage
及 chart history。若輸出需修正，記錄原有問題、預期差異、影響週期與
新增 fixture。未通過的來源或 UI 繼續使用既有路徑。

## 測試計畫

### 測試責任

| 功能 | Unit tests | Integration tests | System tests |
| --- | --- | --- | --- |
| Providers 與商品 | 每 source 的 raw parser、錯誤碼、identity、alias、precision、limit、分頁、認證與 capability。至少一個成功及異常 fixture 對每種 wire schema。 | 本地 mock HTTP/WS 驗證歷史分頁、pong、重連和訂閱收尾。覆蓋 Binance/Bybit/MEXC 分市場、MEXC Protobuf、Deriv socket pool、L2 snapshot/delta 和 provider 限流。 | 兩個 pane 同一商品共用一條訂閱，切換市場/週期會退訂，feed 掉線回補，UI 正確顯示原生、輪詢、延遲、需登入和市場休市。 |
| 時間、價格與 coverage | OHLCV aggregation、缺量、日曆、DST、CME RTH/ETH、CN 夜盤、午休/假日、Fugle/Alpaca 公司行動、revision、稀疏缺口。Property tests 驗排序、重複事件、decimal 解析及區間分割。 | 回放 provider fixtures 直到 CandleStore/API，驗重送、遲到更新、跨 epoch、basis cache invalidation、archive 與 seconds trades。Fake clock 驅動 stale、修復、fallback 與恢復。 | 從真實服務拓樸回放開盤與跨假日情境。往左分頁保持 viewport，各來源維持獨立 basis。恢復後同一條 confirmed bar 的策略訊號只送一次。 |
| K 線連續性回歸 | 驗 0050 拆分、反分割/除權息、分鐘先還原再聚合、Alpaca closing print 與 volume 換算、真跳空與無量區間。缺少證據時回報錯誤。 | 用 fake clock 驗未變因子的 cache、變動後失效、跨 epoch 重試及舊回應拒絕。模擬重啟後的秒線重算、WS 斷線和同源缺口回補。對比修復後的 bar 數、時間、OHLCV、revision 及剩餘缺口。 | 圖表保持開啟時注入公司行動修訂，再驗自動換頁、往左分頁、切換週期、指標重算、重連回補及重載，確認無跨基準假跳空。原始模式與真實跳空依契約仍有價差。歷史 request 超時後可 Retry。 |
| Feed 權利和 failover | 產品／tenant／operation 的 entitlement 矩陣，source priority，限流、超時、可觀察錯誤與 redaction。 | Yahoo 與配置的正式 provider mocks、限流及授權成功/不符切換，cache partition；WS/REST/CSV/MCP 使用同一授權判斷。 | 使用兩租戶，其中一方權限受限。驗 UI、匯出與腳本無越權；primary 不可用時顯示來源變更，策略仍鎖定選定 feed。 |
| UI、圖表與資料遷移 | 依圖型 registry 驗全部轉換、座標/scale、DPR、draw geometry、hit-test、undo/redo、各版面與同步組合、alias 與未知工具 round-trip。 | 真實 Wasm 元件＋模擬 API，驗同步、熱鍵、拖曳、空資料、圖表操作、caption、彈窗、儲存/重載；v1/v2 export 和圖片/table fixtures。 | Chromium/Firefox/WebKit 跑舊工作區匯入、編輯、回放、截圖、popout、跨頁重載、匯出再匯入。多 pane、寬窄畫面、鍵盤及 a11y 回歸。 |
| Scripts、MCP、警報 | 驗兩種 SDK 的四角色、參數 schema、型別、缺值、歷史/即時暫定狀態、rollback、HTF/LTF alignment、圖形指令、完整策略模擬、alert 去重、Filter 資料不足、版本 hash、MCP scopes。 | Rust/Python 各四個角色以同一組資料比對，包含 warmup、缺口、歷史/即時結果、策略訂單與報表、alert 頻率及 scan outcome。兩種 worker 驗證超時/超量、取消、權限、tenant 隔離、restart、快取隔離與 outbox retry。舊 Python 資料和 MCP 介面可讀。 | 兩種語言分別建立、匯入、驗證、預覽與執行四種角色。一個工作區同時套用雙語指標與篩選、送測試告警，兩種策略都走回測和 PAPER → 風控 → OMS → audit。重新部署、版本切換與 rollback 後檢查配置與告警/策略 checkpoint。 |
| Execution、broker、儲存 | 風控限額、tick/lot/fee、idempotency、狀態機、reduce-only、簽名向量、vault 舊 envelope、audit hash、fail-closed。 | SQLite/PostgreSQL migration、unique constraint、CAS/transaction、vault 正反向互讀；mock broker 與 crypto 模擬部分成交、斷線、亂序、cancel/fill race、遺失 ACK。 | Docker 環境跑 paper/shadow、拒單、kill switch、step-up/revoke、重啟恢復、雙服務遷移與回滾演練。核准的 broker simulation/testnet 為獨立 job。 |
| 發行和負載 | 一致的時間/大小上限、CI schema parity、第三方 notices 生成驗證。 | 清空環境安裝/建置，檢查 SBOM、OCI、靜態產物、source archive；加壓 watcher、HTTP、WS ingest、慢 consumer 與 cancellation。 | Compose 對 production-like stack 做 cold-start、持續壓測、容器重啟、備份還原、回滾與 runtime dependency smoke。檢查 Release 下載物安裝、授權、觸發一次端到端行情與紙上交易。 |
| 架構與視覺一致性 | Cargo/module 相依規則、圖表與 provider ports、registry 依賴、lifecycle、命令及 renderer 隔離。 | 透過同一 contract 換 mock、新舊 provider 與 renderer，驗 feature 啟停、persist/restore、outbox、OMS gate 與信任邊界。 | 以三個原 service 單元部署與分開回滾；固定資料做 Opentern 基準截圖對照及鍵盤/指標流程，對照所有主要畫面及桌面各平台。 |
| 102 個指標和完整按鍵 | 確認 Rust 指標 ID 集合、每項數值/缺值/繪圖規格及 73 個 action 預設表。 | 指標逐根/批次/增量結果與雙語呼叫一致；快捷鍵重綁、清除、重設、衝突、存重載、場景焦點及 IME。 | 每項指標可由 UI 加入和復原。逐個 action 實際用鍵盤觸發，情境按鍵、桌面平台修飾鍵、Web 替代鍵及操作結果有回歸記錄。 |

### 既有測試與新測試對應

- **保住 baseline。** 以 Market 的 `tests/{unit,contract,integration,network}`、
  Execution 的 `tests/{unit,integration,chaos}`，Terminal 的 Vitest、
  `apps/web/e2e`、`e2e-fullstack`，及 `system-tests/` 建 coverage
  traceability。對每一種現行測試情境標記重用、移植、合併或經審核的淘汰。
  用獨立或允許來源重建 TradeX 衍生 fixtures 並驗相同行為。
- **既有 K 線修正。** 切換前須跑過現行與 Rust 的等價案例，涵蓋
  `test_fugle.py`、`test_price_adjustments.py`、
  `test_alpaca_closing_prints.py`、`test_history_latency.py`、
  `test_coverage.py`、`test_ws_recovery.py` 和 `chart-recovery.spec.ts`。
  [行情回歸案例](../../joseph-market-engine/tests/unit/market_data/) ·
  [全端圖表恢復案例](../../joseph-terminal/apps/web/e2e-fullstack/chart-recovery.spec.ts)
- **Unit。** `cargo test --workspace --locked`，加 property tests 與
  replay golden fixtures。離線、固定 seed 與 fake clock。價格、數量、
  時間、identity、風控、OMS、遷移及安全邊界每個高風險 branch 都要有
  正負向案例，回報 Rust coverage 和未覆蓋分支。
- **Integration。** 用 Rust crate integration tests、可注入 HTTP/WS
  server 和 SQLite/PostgreSQL 容器測試。比對舊、新 service 的
  OpenAPI、AsyncAPI、JSON Schema、正常與錯誤 envelope。
  注入 partial response、401/429、timeout、亂序封包、stale data、程序重啟、
  backpressure、write conflict。Broker、外部通知及 credentials 預設用
  隔離 mock。Report 逐 provider、endpoint、DB backend 列通過率。
- **System。** 在 CI 啟動 production 同拓樸的三個服務，配 replay/mock
  fixtures，透過對外 HTTP/WS/MCP 和瀏覽器執行測試。Wasm、container、DB、
  Alert → Execution 以及 workspace/書籤/匯出全路徑都實際裝配。Playwright
  可以作獨立測試工具，Node runtime 限於測試環境。保留現有 Python
  system-test 流程作遷移基準，Rust harness 有等價案例後接手。
- **語言矩陣。** CI 跑 Rust 核心 profile 與啟用 Python worker 的雙語
  profile。前者驗 Rust 四角色，以及 Python 腳本資料保留和能力提示。
  後者驗兩種語言各四角色、混合工作區、舊 Python ABC 與腳本版本相容，
  並檢查 language、role、tenant 資料和 cache 互相隔離。
- **外部驗證。** CI 合併的硬性測試全部可離線重現。用自願提供的測試
  credentials 做定期唯讀 venue smoke、broker sandbox/紙上、服務商權利和
  可用性確認。每個啟用的 feed 都需有正常/異常案例的驗證記錄。
  Release evidence 明列未驗證的 credential path。

### 發布通過條件

- CI 跑 `cargo fmt --all -- --check`、
  `cargo clippy --workspace --all-targets -- -D warnings`、Cargo 測試及
  Rust/Wasm 各 production feature 組合的 build。Linux 容器與 Chromium/
  Firefox/WebKit browser tests 有記錄。Python SDK/worker 的格式、型別、
  unit、integration 及 dual-runtime system tests 持續納入合併門檻。
  終端相容期間同時跑現有 TS checks。
- 逐案追蹤 unit、integration、system 的需求對應、測試名稱、結果和
  遺留項。故障注入、租戶隔離、live gate、single order writer、audit
  一致性、匯入/回滾等發布關鍵案例有穩定證據。Fixture 命中與 skip 原因可查。
- 在同硬體、相同 feed fixture 上測 baseline 和候選版的 cold chart
  load、pan/zoom p95、8-pane frame latency、WS lag、斷線恢復時間與
  RSS。階段 0 先固定 baseline 和允收差值。舊商品同來源的 confirmed
  candle、signal、order/audit 序列必須符合契約。以固定 Opentern
  截圖驗收配色、排版與共同的互動狀態，預先明列跨 OS 字型 rasterization
  的像素比較容差。Joseph 專屬流程與 Rust/Python 的內容差異分別有測試。
- Release evidence 附 source/SBOM、測試、遷移校驗與實際回滾演練結果。
  發布分 cohort，持續查看缺口率、延遲、permission errors、告警/訂單
  重複、broker reconciliation lag。逐項驗證 TradeX 移除、原生 Rust Pine 引擎、
  Rust 核心交付及雙語 SDK 功能對等。

## MIT 發布條件

1. 每個現行檔案及出貨元件有來源和授權依據。Joseph 原先 MIT 的部分使用
   歷史原文 `licenses/MIT-joseph-original.txt`。後續新增/修改要查其來源與
   貢獻權利。對仍以 AGPL 發布且權利未釐清的內容，取得授權、替換或從該
   release 移出。移植到 Rust 後繼續追蹤原始來源的授權。
2. 收錄 Opentern MIT 來源的每個移植模組記入 repo path、commit、copyright
   和修改。發行物附 MIT 原文與 `Copyright (c) 2026 Ahaan Shah`。
   凡保留的第三方元件依各自原授權收錄 notices。逐檔核對 MPL-2.0 指標/參考腳本、字型 OFL、第三方圖示、品牌、
   成分名單及行情使用權。要維持純 MIT 的第一方程式時，以可用來源
   或獨立實作交付等價功能。
   [Opentern MIT][ot-license] · [第三方授權][ot-notices] · [MIT 條款](https://opensource.org/license/mit)
3. 對 source archive、Cargo/Python/過渡 npm 依賴、產出的 Wasm/JS、
   容器層及選用 image profiles 做 SBOM/內容稽核。檢查 TradeX runtime、
   snapshot、AGPL 衍生檔及前端 assets 皆已替換。重新核對 `LICENSE`、
   `NOTICE`、SPDX headers、package metadata、docs、授權頁與 OCI labels。
4. 老發行版、已發出的映像和對應原始碼依當時授權保留。MIT 標示用於通過
   這些條件的新版本。改授權前由維護者確認權利鏈及審查結果。
   [GNU Affero GPL v3 原文](https://www.gnu.org/licenses/agpl-3.0.html) ·
   [GNU 授權 FAQ](https://www.gnu.org/licenses/gpl-faq.html)

## 第一個實作 PR

提交基準 fixture 和可執行的單一垂直切片。先建立最小 Cargo workspace
與 contract types，以 Binance spot `BTCUSDT` 和既有 perpetual fixture
為例，交付歷史、更新、斷線回補、資料來源顯示與 Rust 圖表 spike。
同一階段以固定的三市場 fixtures 交付 Opentern 熱力圖第一個完整切片，
使市場切換、週期、hover、sector zoom、Esc 和點 tile 開圖均可驗收。
輸入從 [market contracts](../../joseph-terminal/packages/contracts/schemas/market.schema.json)、
[現有 market router](../../joseph-market-engine/src/joseph/api/routers/market.py)
及 Opentern 固定的 `crates/data/src/{provider,binance,overview}.rs` 推導。驗收包含
parser/merge unit tests、mock provider integration tests，以及 Docker
啟動後從 API 到瀏覽器顯示、重連與回補的 system test。合併前提交 source
provenance 表、baseline 與退出切片的設定。首個 PR 仍以現行授權發布。

[ot-site]: https://ahaan-shah.github.io/opentern/
[ot-src]: https://github.com/ahaan-shah/opentern/tree/12741375f6ca9f59fde9e1cfdec3ac49f13a300d
[ot-provider]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/data/src/provider.rs
[ot-hub]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/data/src/hub.rs
[ot-data]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/docs/notes/data.md
[ot-readme]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/README.md
[ot-yahoo]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/data/src/yahoo.rs
[ot-ui]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/docs/ui-guide.md
[ot-shell]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/shell.rs
[ot-crates]: https://github.com/ahaan-shah/opentern/tree/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates
[ot-builtins]: https://github.com/ahaan-shah/opentern/tree/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/series/src/builtins
[ot-changelog]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/CHANGELOG.md
[ot-map-shot]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/site/media/overview.webp
[ot-overview-ui]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/overview.rs
[ot-markets]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/docs/notes/markets.md
[ot-overview-data]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/data/src/overview.rs
[ot-drive]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/drive.rs
[ot-license]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/LICENSE
[ot-notices]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/THIRD-PARTY-LICENSES.txt
[ot-keys]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/keys.rs
[ot-draw-keys]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/chart/draw.rs
[ot-app-keys]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/app.rs
[ot-editor-keys]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/editor.rs
[ot-symbol-keys]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/dialogs/symbol.rs
[ot-chart-notes]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/docs/notes/charts-ui.md
[ot-indicators]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/docs/indicators.md
[ot-bundled]: https://github.com/ahaan-shah/opentern/blob/12741375f6ca9f59fde9e1cfdec3ac49f13a300d/crates/app/src/sources.rs
