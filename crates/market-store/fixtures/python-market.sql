BEGIN TRANSACTION;
CREATE TABLE alert_outbox (
	delivery_id VARCHAR(64) NOT NULL, 
	idempotency_key VARCHAR(512) NOT NULL, 
	tenant_id VARCHAR(128) NOT NULL, 
	channel VARCHAR(16) NOT NULL, 
	target VARCHAR(512) NOT NULL, 
	payload_json TEXT NOT NULL, 
	status VARCHAR(16) NOT NULL, 
	attempts INTEGER NOT NULL, 
	next_attempt_ms BIGINT NOT NULL, 
	last_error TEXT, 
	created_at_ms BIGINT NOT NULL, 
	delivered_at_ms BIGINT, 
	PRIMARY KEY (delivery_id), 
	UNIQUE (idempotency_key)
);
INSERT INTO "alert_outbox" VALUES('dlv-0001','sig-5c1d0b0f6a3e4d2c9b8a7f6e5d4c3b2a:WEBHOOK:https://hooks.example.test/joseph','tenant-01','WEBHOOK','https://hooks.example.test/joseph','{"bar_close_ms": 1795253400000, "bar_start_ms": 1795252500000, "condition": null, "data_source": "LIVE", "dedupe_key": "strategy|tenant-01|act-0193f0a0|sha256:1111111111111111111111111111111111111111111111111111111111111111|binance:perp:BTCUSDT|1795252500000|ENTRY_CONFIRMED|LONG", "direction": "LONG", "entry_price": "94790", "evaluated_at_ms": 1795253400120, "instrument_id": "binance:perp:BTCUSDT", "kind": "ENTRY_CONFIRMED", "message": "EMA trend LONG entry on binance:perp:BTCUSDT 15m: close above EMA", "mode": "PAPER", "rr": "3.00", "severity": "ENTRY", "signal_id": "sig-5c1d0b0f6a3e4d2c9b8a7f6e5d4c3b2a", "source_hash": "sha256:1111111111111111111111111111111111111111111111111111111111111111", "stop_price": "94430", "strategy_id": "ema-trend-long", "strategy_version_id": "ema-trend-long:v3", "target_price": "95870", "tenant_id": "tenant-01", "timeframe": "15m"}','PENDING',2,1795253460000,'HTTP 503 from webhook',1795253400200,NULL);
INSERT INTO "alert_outbox" VALUES('dlv-0002','sig-5c1d0b0f6a3e4d2c9b8a7f6e5d4c3b2a:UI:tenant-01','tenant-01','UI','tenant-01','{"bar_close_ms": 1795253400000, "bar_start_ms": 1795252500000, "condition": null, "data_source": "LIVE", "dedupe_key": "strategy|tenant-01|act-0193f0a0|sha256:1111111111111111111111111111111111111111111111111111111111111111|binance:perp:BTCUSDT|1795252500000|ENTRY_CONFIRMED|LONG", "direction": "LONG", "entry_price": "94790", "evaluated_at_ms": 1795253400120, "instrument_id": "binance:perp:BTCUSDT", "kind": "ENTRY_CONFIRMED", "message": "EMA trend LONG entry on binance:perp:BTCUSDT 15m: close above EMA", "mode": "PAPER", "rr": "3.00", "severity": "ENTRY", "signal_id": "sig-5c1d0b0f6a3e4d2c9b8a7f6e5d4c3b2a", "source_hash": "sha256:1111111111111111111111111111111111111111111111111111111111111111", "stop_price": "94430", "strategy_id": "ema-trend-long", "strategy_version_id": "ema-trend-long:v3", "target_price": "95870", "tenant_id": "tenant-01", "timeframe": "15m"}','DELIVERED',1,1795253400200,NULL,1795253400200,1795253400300);
INSERT INTO "alert_outbox" VALUES('dlv-0003','sig-7e3f2d2b8c5a6f4e1d0c9b8a7f6e5d4c:TELEGRAM:12345','tenant-01','TELEGRAM','12345','{"bar_close_ms": 1795253400000, "bar_start_ms": 1795252500000, "condition": "cross_up", "data_source": "LIVE", "dedupe_key": "alert|tenant-01|job-0193f0a0|7|cross_up|1795252500000", "direction": "NONE", "entry_price": null, "evaluated_at_ms": 1795253400150, "instrument_id": "binance:perp:BTCUSDT", "kind": "CUSTOM_ALERT", "message": "BTC crossed above 95000", "mode": "ALERT_ONLY", "rr": null, "severity": "WARNING", "signal_id": "sig-7e3f2d2b8c5a6f4e1d0c9b8a7f6e5d4c", "source_hash": "sha256:2222222222222222222222222222222222222222222222222222222222222222", "stop_price": null, "strategy_id": "price-cross-alert", "strategy_version_id": "price-cross-alert:v7", "target_price": null, "tenant_id": "tenant-01", "timeframe": "15m"}','DEAD',8,1795260000000,'chat not found',1795253400250,NULL);
CREATE TABLE alert_subscriptions (
	subscription_id VARCHAR(64) NOT NULL, 
	tenant_id VARCHAR(128) NOT NULL, 
	body_json TEXT NOT NULL, 
	PRIMARY KEY (subscription_id)
);
CREATE TABLE inbox (
	consumer VARCHAR(100) NOT NULL, 
	idempotency_key VARCHAR(200) NOT NULL, 
	processed_at_ms BIGINT NOT NULL, 
	PRIMARY KEY (consumer, idempotency_key)
);
CREATE TABLE outbox (
	seq INTEGER NOT NULL, 
	event_id VARCHAR(64) NOT NULL, 
	aggregate_id VARCHAR(200) NOT NULL, 
	event_key VARCHAR(200) NOT NULL, 
	event_type VARCHAR(100) NOT NULL, 
	schema_version INTEGER NOT NULL, 
	payload TEXT NOT NULL, 
	ts_ms BIGINT NOT NULL, 
	correlation_id VARCHAR(64), 
	state VARCHAR(16) NOT NULL, 
	attempts INTEGER NOT NULL, 
	last_error VARCHAR(500), 
	PRIMARY KEY (seq), 
	CONSTRAINT uq_outbox_key UNIQUE (aggregate_id, event_key), 
	UNIQUE (event_id)
);
CREATE TABLE python_script_heads (
	tenant_id VARCHAR(128) NOT NULL, 
	script_id VARCHAR(64) NOT NULL, 
	version INTEGER NOT NULL, 
	PRIMARY KEY (tenant_id, script_id)
);
INSERT INTO "python_script_heads" VALUES('tenant-01','close-plot',2);
INSERT INTO "python_script_heads" VALUES('tenant-02','close-plot',1);
CREATE TABLE python_script_versions (
	tenant_id VARCHAR(128) NOT NULL, 
	script_id VARCHAR(64) NOT NULL, 
	version INTEGER NOT NULL, 
	body_json TEXT NOT NULL, 
	PRIMARY KEY (tenant_id, script_id, version)
);
INSERT INTO "python_script_versions" VALUES('tenant-01','close-plot',1,'{"script_id":"close-plot","kind":"indicator","name":"Close-Plot","source":"from joseph_script import Indicator\n\n\nclass Close(Indicator):\n    def on_bar(self, ctx):\n        ctx.plot(''Close'', ctx.bar[''close''])\n","overlay":true,"defaults":{"length":20},"libraries":{},"expected_version":null,"requests":{},"declared":false,"module":null,"modules":{},"inputs":{},"short_title":"","description":"","category":"","periods":[],"metrics":[],"version":1,"source_hash":"sha256:522592c4182630c13c8fba184b82f8d4b622df049d1b2f4c069d45977e2c724a","created_at_ms":1795000000000}');
INSERT INTO "python_script_versions" VALUES('tenant-01','close-plot',2,'{"script_id":"close-plot","kind":"indicator","name":"Close-Plot","source":"from joseph_script import Indicator\n\n\nclass Close(Indicator):\n    def on_bar(self, ctx):\n        ctx.plot(''Close'', ctx.bar[''close''])\n\n","overlay":true,"defaults":{"length":21.5},"libraries":{},"expected_version":null,"requests":{},"declared":false,"module":null,"modules":{},"inputs":{"length":{"default":20,"title":"Length","minimum":1.0,"maximum":null,"options":null,"step":null,"group":"","tooltip":""}},"short_title":"","description":"","category":"","periods":[],"metrics":[],"version":2,"source_hash":"sha256:0ddbcb4e704bade23cae21f683a65454ce1f162cd96539f9564b62ea003461d8","created_at_ms":1795000060000}');
INSERT INTO "python_script_versions" VALUES('tenant-01','old-lib',1,'{"script_id":"old-lib","kind":"library","name":"Old-Lib","source":"from joseph_script import Library\n\n\nclass Helpers(Library):\n    def exports(self):\n        return {''one'': 1}\n","overlay":true,"defaults":{},"libraries":{},"expected_version":null,"requests":{},"declared":false,"module":null,"modules":{},"inputs":{},"short_title":"","description":"","category":"","periods":[],"metrics":[],"version":1,"source_hash":"sha256:ffeb10d4b1ab38042f3d5f6e53d150f956ca59aaf31a10b49b78270ebb58b9e4","created_at_ms":1795000120000}');
INSERT INTO "python_script_versions" VALUES('tenant-02','close-plot',1,'{"script_id":"close-plot","kind":"indicator","name":"Close-Plot","source":"from joseph_script import Indicator\n\n\nclass Close(Indicator):\n    def on_bar(self, ctx):\n        ctx.plot(''Close'', ctx.bar[''close''])\n","overlay":true,"defaults":{},"libraries":{},"expected_version":null,"requests":{},"declared":false,"module":null,"modules":{},"inputs":{},"short_title":"","description":"","category":"","periods":[],"metrics":[],"version":1,"source_hash":"sha256:e2ae8f597a8568041b0b3a5dacd2c26acf3f27765b8a8f8b4839ad5aa7fe17a9","created_at_ms":1795000180000}');
CREATE TABLE signals (
	signal_id VARCHAR(64) NOT NULL, 
	tenant_id VARCHAR(128) NOT NULL, 
	dedupe_key VARCHAR(512) NOT NULL, 
	strategy_id VARCHAR(64) NOT NULL, 
	strategy_version_id VARCHAR(80) NOT NULL, 
	instrument_id VARCHAR(96) NOT NULL, 
	kind VARCHAR(32) NOT NULL, 
	bar_close_ms BIGINT NOT NULL, 
	body_json TEXT NOT NULL, 
	PRIMARY KEY (signal_id), 
	CONSTRAINT uq_signals_dedupe UNIQUE (tenant_id, dedupe_key)
);
INSERT INTO "signals" VALUES('sig-5c1d0b0f6a3e4d2c9b8a7f6e5d4c3b2a','tenant-01','strategy|tenant-01|act-0193f0a0|sha256:1111111111111111111111111111111111111111111111111111111111111111|binance:perp:BTCUSDT|1795252500000|ENTRY_CONFIRMED|LONG','ema-trend-long','ema-trend-long:v3','binance:perp:BTCUSDT','ENTRY_CONFIRMED',1795253400000,'{"bar_close_ms": 1795253400000, "bar_start_ms": 1795252500000, "condition": null, "data_source": "LIVE", "dedupe_key": "strategy|tenant-01|act-0193f0a0|sha256:1111111111111111111111111111111111111111111111111111111111111111|binance:perp:BTCUSDT|1795252500000|ENTRY_CONFIRMED|LONG", "direction": "LONG", "entry_price": "94790", "evaluated_at_ms": 1795253400120, "instrument_id": "binance:perp:BTCUSDT", "kind": "ENTRY_CONFIRMED", "message": "EMA trend LONG entry on binance:perp:BTCUSDT 15m: close above EMA", "mode": "PAPER", "rr": "3", "severity": "ENTRY", "signal_id": "sig-5c1d0b0f6a3e4d2c9b8a7f6e5d4c3b2a", "source_hash": "sha256:1111111111111111111111111111111111111111111111111111111111111111", "stop_price": "94430", "strategy_id": "ema-trend-long", "strategy_version_id": "ema-trend-long:v3", "target_price": "95870", "tenant_id": "tenant-01", "timeframe": "15m"}');
INSERT INTO "signals" VALUES('sig-6d2e1c1a7b4f5e3d0c9b8a7f6e5d4c3b','tenant-01','strategy|tenant-01|act-0193f0a0|sha256:1111111111111111111111111111111111111111111111111111111111111111|binance:perp:BTCUSDT|1795253400000|POSITION_EXITED|LONG','ema-trend-long','ema-trend-long:v3','binance:perp:BTCUSDT','POSITION_EXITED',1795254300000,'{"bar_close_ms": 1795254300000, "bar_start_ms": 1795253400000, "condition": null, "data_source": "LIVE", "dedupe_key": "strategy|tenant-01|act-0193f0a0|sha256:1111111111111111111111111111111111111111111111111111111111111111|binance:perp:BTCUSDT|1795253400000|POSITION_EXITED|LONG", "direction": "LONG", "entry_price": null, "evaluated_at_ms": 1795254300090, "instrument_id": "binance:perp:BTCUSDT", "kind": "POSITION_EXITED", "message": "EMA trend LONG exit on binance:perp:BTCUSDT 15m: close below EMA", "mode": "PAPER", "rr": null, "severity": "INFO", "signal_id": "sig-6d2e1c1a7b4f5e3d0c9b8a7f6e5d4c3b", "source_hash": "sha256:1111111111111111111111111111111111111111111111111111111111111111", "stop_price": null, "strategy_id": "ema-trend-long", "strategy_version_id": "ema-trend-long:v3", "target_price": null, "tenant_id": "tenant-01", "timeframe": "15m"}');
INSERT INTO "signals" VALUES('sig-7e3f2d2b8c5a6f4e1d0c9b8a7f6e5d4c','tenant-01','alert|tenant-01|job-0193f0a0|7|cross_up|1795252500000','price-cross-alert','price-cross-alert:v7','binance:perp:BTCUSDT','CUSTOM_ALERT',1795253400000,'{"bar_close_ms": 1795253400000, "bar_start_ms": 1795252500000, "condition": "cross_up", "data_source": "LIVE", "dedupe_key": "alert|tenant-01|job-0193f0a0|7|cross_up|1795252500000", "direction": "NONE", "entry_price": null, "evaluated_at_ms": 1795253400150, "instrument_id": "binance:perp:BTCUSDT", "kind": "CUSTOM_ALERT", "message": "BTC crossed above 95000", "mode": "ALERT_ONLY", "rr": null, "severity": "WARNING", "signal_id": "sig-7e3f2d2b8c5a6f4e1d0c9b8a7f6e5d4c", "source_hash": "sha256:2222222222222222222222222222222222222222222222222222222222222222", "stop_price": null, "strategy_id": "price-cross-alert", "strategy_version_id": "price-cross-alert:v7", "target_price": null, "tenant_id": "tenant-01", "timeframe": "15m"}');
CREATE TABLE sparse_bar_coverage (
	instrument_id VARCHAR(96) NOT NULL, 
	provider VARCHAR(32) NOT NULL, 
	from_ms BIGINT NOT NULL, 
	to_ms BIGINT NOT NULL, 
	PRIMARY KEY (instrument_id, provider, from_ms)
);
INSERT INTO "sparse_bar_coverage" VALUES('lighter:perp:ETH','lighter',1795000020000,1795000200000);
INSERT INTO "sparse_bar_coverage" VALUES('lighter:perp:ETH','lighter',1795000600000,1795000660000);
CREATE TABLE sparse_bars (
	instrument_id VARCHAR(96) NOT NULL, 
	provider VARCHAR(32) NOT NULL, 
	start_ms BIGINT NOT NULL, 
	open VARCHAR(48) NOT NULL, 
	high VARCHAR(48) NOT NULL, 
	low VARCHAR(48) NOT NULL, 
	close VARCHAR(48) NOT NULL, 
	base_volume VARCHAR(48) NOT NULL, 
	quote_turnover VARCHAR(48), 
	taker_buy_base_volume VARCHAR(48), 
	taker_buy_method VARCHAR(16), 
	trade_count INTEGER, 
	event_ts_ms BIGINT, 
	source VARCHAR(64) NOT NULL, 
	received_at_ms BIGINT NOT NULL, 
	PRIMARY KEY (instrument_id, provider, start_ms)
);
INSERT INTO "sparse_bars" VALUES('lighter:perp:ETH','lighter',1795000020000,'3120.5','3121.25','3119','3120.75','12.345','38521.7','6.1','classified',42,1795000079900,'lighter.ws',1795000080015);
INSERT INTO "sparse_bars" VALUES('lighter:perp:ETH','lighter',1795000080000,'3120.75','3120.75','3120.75','3120.75','0',NULL,NULL,NULL,NULL,NULL,'lighter.trades',1795000140002);
CREATE INDEX ix_alert_outbox_due ON alert_outbox (status, next_attempt_ms);
CREATE INDEX ix_alert_subscriptions_tenant_id ON alert_subscriptions (tenant_id);
CREATE INDEX ix_signals_tenant_close ON signals (tenant_id, bar_close_ms);
COMMIT;
