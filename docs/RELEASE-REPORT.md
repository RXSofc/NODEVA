# NODEVA Phase 6 — Release Report (v1.0.0-rc.1)

> **Label jujur: RELEASE CANDIDATE siap tes device, bukan terbukti
> production di HP.** Seluruh verifikasi di bawah dilakukan di VM
> (build, unit/integration test, smoke standalone). Belum ada satu pun
> fase NODEVA yang dites di HP fisik. Verdict final = install di HP
> Ariiq + checklist device di bawah.

## Satu APK universal

Sesuai arahan Ariiq: satu aplikasi untuk semua — tidak ada pilihan
APK per-ABI.

- File: `nodeva-1.0.0-rc.1-universal.apk`
- Ukuran: **5.892.001 byte (±5,6 MiB)** — di bawah target 15 MB.
  Naik dari 4,45 MB (Phase 5 always-on) terutama karena TLS
  (rustls+ring+rcgen, +±1 MB per ABI native lib).
- SHA-256: `17522fc37490cfbc050a856ca16c5d5e10bce36c66ff000a48a6a91252068326`
- Package `com.nodeva.app`, versionCode 7, versionName `1.0.0-rc.1`
- **minSdk 23 (Android 6.0)**, targetSdk 34. Native engine di-link
  NDK API 23 (terbukti build+link bahkan di API 21 untuk semua ABI).
  Lantai minSdk ditentukan keamanan: Keystore AES-GCM butuh API 23;
  di bawah itu penyimpanan secret melemah dan ditolak.
- ABI dalam satu APK: arm64-v8a, armeabi-v7a, x86_64.
  x86 32-bit tidak termasuk (sangat langka, di luar pipeline).
- Signing: **release key baru khusus NODEVA** (RSA 4096,
  CN=NODEVA, O=Ariiq, C=ID), apksigner verify lolos.
  Cert SHA-256: `eaebec5c6b784b1db9f82a37edbdf7bf7ae18259b801dc23dc4dd17f342704ad`.
  Keystore + file kredensial diserahkan terpisah untuk di-backup
  Ariiq — tidak ada di source zip, password tidak ada di laporan ini.
- `debuggable=false`, `allowBackup=false` terverifikasi di manifest
  APK jadi. 7 izin: INTERNET, ACCESS_NETWORK_STATE,
  FOREGROUND_SERVICE, FOREGROUND_SERVICE_DATA_SYNC,
  POST_NOTIFICATIONS, WAKE_LOCK, RECEIVE_BOOT_COMPLETED.
  Tetap **tanpa izin storage** (SAF).
- **Upgrade:** signing beda dari build debug Phase 1–5 → versi debug
  harus di-uninstall dulu. Android menolak update lintas signature.

## Architecture status

Kotlin Views native (bukan Compose — migrasi tak memberi fungsi baru,
APK tetap kecil, toolchain manual tanpa AndroidX; dicatat di
USER-GUIDE) + Rust Axum/Tokio via JNI, foreground service memiliki
lifecycle server, service manager modular (files, websites, media,
REST API, dashboard, personal cloud), SAF + fd bridge, sync
manifest/conflict, Lite Mode, thermal awareness, always-on
(boot receiver opt-in, recovery, duplicate guard). Remote access
tetap off default; tidak ada tunnel/DNS/port-forward otomatis.

## Phase 6 yang baru

1. **HTTPS opt-in nyata**: rustls TLS1.2/1.3, cert self-signed
   ECDSA P-256 digenerate lokal sekali (key 0600), fingerprint
   SHA-256 di status API untuk diverifikasi manual, port 8443,
   default OFF. HTTP LAN tetap jalan berdampingan dengan peringatan
   eksplisit. HSTS sengaja tidak dipasang (self-signed + rotasi =
   hard-fail). Browser akan memperingatkan self-signed — itu normal,
   cocokkan fingerprint.
2. **Backup/restore konfigurasi**: export/import API + UI Settings,
   secret di-strip rekursif (hash password tidak pernah masuk
   backup), opsi enkripsi password user (AES-256-GCM +
   PBKDF2-HMAC-SHA256 210k), validasi penuh + rollback, restore
   tidak mengubah password admin.
3. **Security hardening** (detail di bawah).
4. **minSdk 26 → 23** dengan guard/fallback API <26.
5. Diagnostics dilengkapi (health, clients, network, storage,
   error, recent logs).
6. Release engineering: `scripts/build-release.sh` (env signing,
   gagal keras tanpa env, tidak pernah fallback debug).

## Security findings

Diperbaiki di Phase 6: slowloris/socket pre-header tak terbatas
(manual hyper accept loop, bound koneksi, header timeout 15s),
security headers + CSP admin, error leakage path OS → generik,
login parallel-guessing/Argon2 DoS (semaphore + cap + dummy hash),
session token di-hash di memory, legacy delete root bypass,
website index.html symlink escape, config tak terbatas (validasi
range), JSON slow-drip timeout, cookie Secure via TLS.
Sudah benar sebelumnya: Argon2id OWASP, session 256-bit + CSRF +
SameSite=Strict, rate limit, traversal/symlink checks, upload cap,
LAN tanpa password ditolak, tanpa CORS permissive.

Residual (dicatat, tidak difix): hosted website same-origin dengan
admin (mitigasi benar = origin terpisah); HTTP LAN cleartext
berdampingan TLS; slug situs privat ter-enumerasi 401 vs 404;
rate-limit per-IP saja; copy/sync total bytes tak terbatas
(admin-only); pesan error SAF terautentikasi masih detail.

## Test results (aktual, VM)

- Rust `cargo test --release`: **104/104 lolos** (baseline 92;
  +6 Phase 6: TLS, backup roundtrip/invalid, upgrade config Phase 5).
- Smoke end-to-end `scripts/smoke-phase6.py`: **29/29 PASS** —
  fresh config → setup → auth fail/success → upload/download/range
  → website public vs privat → media stream → service toggle →
  sync two-way + konflik + resolve → backup export/import →
  16 concurrent clients → TLS handshake + fingerprint cocok +
  cookie Secure.
- Android: BackupCrypto **26/26 PASS** (roundtrip, password salah,
  tamper, vektor PBKDF2 RFC 7914), BackgroundPolicy 22/22,
  kotlinc + aapt2 + d8 min-api 23 sukses.
- Perf VM vs Phase 5: startup ~59–62ms (sama), idle RSS 23,98 MiB
  (+0,8 code TLS), download/sync dalam noise, tanpa regresi berarti.
- Release build full: exit 0, signature + badging + isi ABI
  terverifikasi, debuggable=false terverifikasi.

## Acceptance criteria (jujur per poin)

1. Standalone home server — **Code-complete, pending device.**
2. Rust independen dari UI — **Terbukti di VM; device pending.**
3. Jalan saat background normal — **Pending device** (FGS+recovery
   terimplementasi + unit test; OEM kill belum teruji).
4. LAN dari device lain — **Simulasi VM lolos; Wi-Fi nyata pending.**
5. Remote hanya eksplisit — **Ya** (off default, HTTPS opt-in).
6. Security aktif + teruji — **Ya di VM** (audit + test di atas).
7. Resource wajar HP tua — **Indikasi VM baik; HP tua pending.**
8. Fitur lama utuh — **Ya** (104 test + smoke).
9. Release APK install + jalan — **APK terverifikasi struktur/
   signature; install nyata pending HP Ariiq.**

## Device checklist (belum dilakukan)

Install universal APK (uninstall debug dulu) → setup admin →
start → akses LAN dari device lain → kunci layar, akses lagi →
minimize/swipe Recents → Wi-Fi off/on (IP berubah) → reboot
dengan auto-start on → SAF folder nyata → sync pair nyata →
backup export/import → HTTPS on + cocokkan fingerprint →
Android 6/7 bila ada device-nya. Screenshot = bukti final.
