#ifndef MC_FFI_H
#define MC_FFI_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Opaque handle owning a running native receiver and optional outbound clipboard
 * synchronization worker thread.
 */
typedef struct McServiceHandle McServiceHandle;

/**
 * Frees any heap-allocated UTF-8 JSON string returned by `mc_*` functions.
 * Passing NULL is a safe no-op.
 */
void mc_string_free(char *ptr);

/**
 * Returns the current Xiaomi account & certificate enrollment status as JSON:
 * `{"ok": { logged_in, source, user_id_masked, uid_hash_hex, cert_enrolled, did_short, did_long, account_path, cert_path }}`
 * or `{"error": "..."}`.
 */
char *mc_account_status(void);

/**
 * Starts a Xiaomi Passport QR login session.
 * Returns `{"ok": { login_url, qr_image_url, lp_url, qr_tips, timeout_secs }}`
 * or `{"error": "..."}`.
 */
char *mc_qr_login_start(void);

/**
 * Blocks on Passport long-polling until the user confirms the QR login on mobile.
 * Saves `~/.config/mcl/account.json` (mode 0600) and optionally enrolls Cert2/Cert3
 * into `~/.config/mcl/identity.json`.
 * Returns `{"ok": <account status>}` or `{"error": "..."}`.
 */
char *mc_qr_login_poll(const char *session_json, bool auto_enroll);

/**
 * Enrolls or refreshes Xiaomi-signed Cert2/Cert3 into `~/.config/mcl/identity.json`.
 * Returns `{"ok": <account status>}` or `{"error": "..."}`.
 */
char *mc_cert_enroll(bool force);

/**
 * Removes saved standalone credentials (and optionally the device certificate bundle).
 * Returns `{"ok": <account status>}` or `{"error": "..."}`.
 */
char *mc_account_logout(bool remove_cert);

/**
 * Discovers nearby Xiaomi / Lyra devices via `_lyra-mdns._udp` within `timeout_ms`.
 * Returns `{"ok": [ { did, name, ip, port, uid_hash_hex, same_account }, ... ]}`
 * or `{"error": "..."}`.
 */
char *mc_discover_peers(uint32_t timeout_ms);

/**
 * Sends one or more local files to a nearby Xiaomi device.
 * `request_json`: `{ target?: string, device_name: string, files: string[], timeout_secs?: number, use_account?: boolean }`.
 * Returns `{"ok": { task_id, files_sent, total_bytes, peer_addr, peer_label }}`
 * or `{"error": "..."}`.
 */
char *mc_send_files(const char *request_json);

/**
 * Starts the native background receiver (`native-serve` equivalent) on a worker thread.
 * `config_json`: `{ device_name, inbox_dir, auto_accept, clipboard_enabled, external_clipboard?, use_account, port }`.
 * On failure returns NULL and writes `{"error": "..."}` into `*out_error_json` (if non-NULL).
 */
McServiceHandle *mc_service_start(const char *config_json, char **out_error_json);

/**
 * Returns a JSON snapshot of the running service status:
 * `{"ok": { running, listen_port, did_short, uid_hash_hex, peer_did, peer_connected, mesh_synced, received_count, clipboard_active, clipboard_peer_addr, last_error }}`.
 */
char *mc_service_status(const McServiceHandle *handle);

/**
 * Drains and returns queued `NativeEvent` entries as a JSON array:
 * `{"ok": [ { kind: "...", ... }, ... ]}`.
 */
char *mc_service_poll_events(const McServiceHandle *handle);

/**
 * Starts proactive `00150323` Mesh / `universalClipboard` sync with `peer_addr` (`ip:port`).
 * Replaces any previous outbound clipboard session.
 */
char *mc_service_connect_clipboard(const McServiceHandle *handle, const char *peer_addr);

/**
 * Stops any active outbound clipboard synchronization session.
 */
char *mc_service_disconnect_clipboard(const McServiceHandle *handle);

/**
 * Pushes locally observed UTF-8 clipboard text into the running service without
 * spawning `pbpaste` / `osascript` subprocesses. Returns `{"ok": true}` or `{"error": "..."}`.
 */
char *mc_service_push_clipboard_text(const McServiceHandle *handle, const char *text);

/**
 * Signals the service (and any outbound clipboard worker) to stop, joins threads,
 * withdraws mDNS advertisement, and frees the handle. Passing NULL is a safe no-op.
 */
void mc_service_stop(McServiceHandle *handle);

#ifdef __cplusplus
}
#endif

#endif /* MC_FFI_H */
