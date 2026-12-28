//! Data layer: Sierra `.scid` L1 reader, `.depth` L2 reader, Parquet I/O,
//! CME trading calendar and disposable bar cache.

pub mod cache;
pub mod calendar;
pub mod continuous;
pub mod depth;
pub mod parquet_io;
pub mod scid;

pub use calendar::{
    cme_early_close_days, cme_session_status, trading_day, trading_day_ids, trading_day_start_ns,
    CmeCloseStatus, CME_PRODUCT_GROUPS,
};
pub use continuous::{stitch_contracts, PriceAdjust, RollReference};
pub use depth::{DepthReader, DepthRecord};
pub use parquet_io::{
    load_bars_any, parquet_file_info, read_bars_parquet, read_bars_parquet_with_extras,
    write_bars_parquet, write_equity_parquet, write_trades_parquet, EquityRow, TradeRowOut,
};
pub use scid::{BarColumns, ScidFile, ScidHeader, ScidRecord};
