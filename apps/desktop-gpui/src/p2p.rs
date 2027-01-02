//! Shared Windows WinRT Autonomous GO backend lives in `mc_daemon::p2p_winrt`.
//! Re-exported here so both `mcl p2p-probe` and the GPUI shell share one copy.

#[allow(unused_imports)]
pub use mc_daemon::p2p::WindowsP2pBackend;
