# NODEVA

**Your old phone. Your own infrastructure.**

> Dokumen ini ditulis agar AI lain (atau manusia) bisa memahami dan
> melanjutkan pengembangan NODEVA **tanpa konteks chat**. Semua klaim
> di sini berasal dari kode aktual di repo ini dan dokumen di `docs/`
> per versi **1.0.0-rc.10** (versionCode 16). Bagian yang belum
> terverifikasi di perangkat fisik ditandai eksplisit — jangan
> menganggapnya terbukti.

---

## Daftar isi

1. [Identitas produk](#1-identitas-produk)
2. [Status & batasan jujur](#2-status--batasan-jujur)
3. [Arsitektur](#3-arsitektur)
4. [Layout monorepo](#4-layout-monorepo)
5. [Fungsi per modul & service](#5-fungsi-per-modul--service)
6. [Keamanan](#6-keamanan)
7. [API ringkas](#7-api-ringkas)
8. [UI / UX — design system](#8-ui--ux--design-system)
9. [UI layar per layar](#9-ui-layar-per-layar)
10. [Web dashboard](#10-web-dashboard)
11. [Build, signing, install](#11-build-signing-install)
12. [Testing & verifikasi](#12-testing--verifikasi)
13. [Konvensi pengembangan (untuk AI lain)](#13-konvensi-pengembangan-untuk-ai-lain)
14. [Riwayat versi](#14-riwayat-versi)
15. [Known limitations & roadmap terbuka](#15-known-limitations--roadmap-terbuka)
16. [Dokumen pendamping](#16-dokumen-pendamping)

---

## 1. Identitas produk

NODEVA mengubah HP Android lama menjadi **home server self-hosted yang
ringan**: file server, hosting website statis, media server, REST API,
personal cloud sync, dan web dashboard — semuanya berjalan di dalam
satu aplikasi Android, di sandbox aplikasi, tanpa cloud wajib.

- **Tagline:** "Your old phone. Your own infrastructure."
- **Package:** `com.nodeva.app`
- **Versi saat ini:** `1.0.0-rc.10`, versionCode 16
- **Target device:** HP lama/low-end — acuan desain RAM 2 GB,
  quad-core ARM, Android 6.0+ (minSdk 23, lihat §3.5). Pemilik proyek
  (Ariiq) mengetes di HP-nya sendiri; screenshot HP beliau adalah
  bukti final untuk UI.
- **Filosofi local-first:**
  - Data tinggal di HP pemilik. Tidak ada akun cloud, tidak ada
    telemetri keluar, tidak ada ketergantungan internet untuk fungsi
    inti (LAN lokal cukup).
  - Server **bind loopback secara default**. Akses LAN hanya setelah
    pengguna mengaktifkannya secara eksplisit di Setup/Settings,
    dengan dialog peringatan.
  - Tidak ada tunnel, port forwarding, atau DNS publik otomatis.
    "Public website" berarti tanpa login di jaringan lokal — **bukan**
    terekspos ke internet.
  - Praktis di atas fitur: setiap service bisa dimatikan total dan
    tidak memakan resource saat mati (lazy init, route group menjawab
    503, resource dilepas).
- **Bukan** clone Nextcloud, bukan file-sharing app generik, bukan
  Linux distro/container/VM di dalam HP, bukan server JVM tertanam.
  Tidak ada PHP/Node/Python/shell untuk website — statis saja.
  Tidak ada transcoding media.

### Target performa (target, bukan klaim)

| Aspek | Target desain |
|---|---|
| Idle RAM | ±30–40 MB bila tercapai |
| Light active workload | ±50–70 MB |
| Idle CPU | minimal, event-driven, tanpa polling loop |
| Release APK | di bawah 15 MB (aktual rc.10: ±5,7 MiB) |
| Streaming file besar | bounded buffer 128 KiB, backpressure |

Angka terukur yang ada berasal dari VM (loopback), **bukan HP fisik**;
lihat `docs/PERFORMANCE.md`. Jangan pernah mengarang angka benchmark
atau telemetri — ini aturan keras proyek (§13).

---

## 2. Status & batasan jujur

- Label yang benar: **release candidate siap tes device**, bukan
  terbukti production di HP. Verifikasi sejauh ini: unit/integration
  test Rust, smoke test standalone di VM, build + signature, dan tes
  manual UI oleh pemilik di HP-nya (screenshot). RAM/CPU/baterai/
  thermal/soak 24 jam di HP low-end **belum terukur**.
- Operasi uninterrupted 24/7 **tidak dijanjikan**: Android dan
  battery manager OEM bisa membunuh proses background; NODEVA
  memulihkan diri bila diizinkan sistem, tapi itu best-effort.
- HTTP LAN adalah default (plain HTTP di jaringan lokal, karena tidak
  ada CA publik yang menerbitkan sertifikat untuk IP LAN HP). HTTPS
  opt-in tersedia (§5.10) dengan sertifikat self-signed lokal.
- Upload **tidak resumable** (tidak ada protokol resume yang teruji;
  jangan mengklaim sebaliknya). Download mendukung HTTP Range.
- Sync hanya antar-root di device yang sama; belum ada peer remote/
  desktop client (protokolnya didokumentasikan di
  `docs/SYNC-PROTOCOL.md` untuk masa depan).
- Thumbnail media: generator **tidak diimplementasikan** (crate image
  berat); endpoint menjawab 501 secara jujur, struktur cache bounded
  -nya nyata dan teruji.
- WorkManager **tidak diimplementasikan** (tidak ada AndroidX di
  toolchain manual); scheduled sync berjalan in-app selama foreground
  service hidup, stub-nya didokumentasikan dan UI menyatakannya.
- Gzip untuk website statis tidak diimplementasikan (conditional
  caching + Range sebagai gantinya; keputusan dicatat di kode).
- Belum dipublish ke Play Store; distribusi sideload APK
  release-signed.

---

## 3. Arsitektur

### 3.1 Gambaran besar

```
┌──────────────────────────── HP Android ────────────────────────────┐
│  Kotlin app (Views native, tanpa AndroidX/Compose)                 │
│  ├─ MainActivity ......... seluruh UI native (satu Activity)       │
│  ├─ ServerService ........ foreground service, pemilik lifecycle  │
│  ├─ BootReceiver ......... auto-start opt-in setelah reboot       │
│  ├─ SafBridge ............ jembatan SAF (DocumentsContract + fd)  │
│  └─ Prefs ................ konfigurasi + secret terenkripsi        │
│              │ JNI (EngineBridge)                                  │
│  Rust engine (libnodeva_engine.so, per ABI)                        │
│  ├─ Axum + Tokio ......... HTTP server, routing, middleware        │
│  ├─ Auth ................. Argon2id, session, CSRF, rate limit    │
│  ├─ Services ............. manager + lifecycle 6 service          │
│  ├─ Files / Transfers .... streaming, Range, cancel, progress     │
│  ├─ Websites / Media ..... static hosting, direct-play streaming  │
│  ├─ Cloud sync ........... comparator, manifest, konflik          │
│  ├─ TLS (opt-in) ......... rustls, self-signed lokal               │
│  └─ Web dashboard ........ HTML/CSS/JS vanilla, embedded di binary │
└────────────────────────────────────────────────────────────────────┘
        ▲ loopback default        ▲ LAN hanya bila diaktifkan user
```

Satu proses, satu listener HTTP (port **8787**), satu listener HTTPS
opsional (port **8443**). Tidak ada proses backend duplikat.

### 3.2 Rust engine

- Crate `nodeva-engine` (`engine/Cargo.toml`, edition 2021, MIT),
  menghasilkan `cdylib` (untuk Android, via JNI) + `rlib` + binary
  standalone untuk pengembangan/smoke test di PC.
- Dependensi inti: **axum 0.8**, **tokio 1** (rt-multi-thread, net,
  time, sync, fs, io-util — fitur `macros`/`signal` sengaja dibuang),
  serde/serde_json, **argon2 0.5**, rand, futures-util, tokio-util,
  hyper/hyper-util/tower-service (serve loop manual agar ada
  header-read timeout + batas koneksi saat accept — perlindungan
  slowloris), **rustls 0.23 + tokio-rustls + rcgen** untuk HTTPS
  opt-in, `jni 0.21` hanya di target Android, `libc` untuk statvfs.
- Sengaja **tidak** memakai tower-http/tracing/SQLite: middleware
  sendiri + log ring bounded lebih ringan. Konfigurasi persisten
  memakai file JSON ringan dengan validasi + rollback, bukan database.
- Profil release: `opt-level = "z"`, LTO, codegen-units 1,
  `panic = "abort"`, strip.
- Worker Tokio: 2 thread normal, 1 thread di Lite Mode. Blocking pool
  dibatasi (8). Argon2 dijalankan di luar async worker agar tidak
  memblokir.
- Buffer streaming **128 KiB** — dipilih dari matriks pengukuran
  16/32/64/128/256 KiB di VM (128 KiB optimal: throughput tertinggi,
  CPU ±30% lebih rendah dari 64 KiB, RSS sama). Lihat
  `docs/PERFORMANCE.md`.

### 3.3 JNI bridge

- `EngineBridge.kt` ↔ `engine/src/jni_bridge.rs`: start/stop server,
  status JSON, kontrol service, dan callback balik ke Kotlin untuk
  SAF.
- JavaVM + GlobalRef class di-pin saat `nativeStart` agar classloader
  benar saat Rust memanggil `SafBridge` dari thread Tokio.
- File SAF di-stream lewat `ParcelFileDescriptor.detachFd()`:
  file descriptor dimiliki Rust, **tanpa menyalin file ke internal
  storage**. Content URI tidak pernah dianggap path filesystem.

### 3.4 Kotlin app — Views tanpa AndroidX/Compose

Keputusan sadar, dicatat berulang di dokumen fase: UI memakai
**Kotlin Views native murni, tanpa AndroidX dan tanpa Compose**,
dibangun manual tanpa Gradle (§11).

Alasan:
- Compose + Gradle menambah megabyte dan beban build untuk nol
  keuntungan fungsional di HP 2 GB.
- Token desain identik, jadi port ke Compose kelak tidak mengubah
  identitas visual.
- Brief awal menyebut Compose Material 3; setiap fase mencatat
  keputusan tidak migrasi tanpa manfaat terukur. **Jangan migrasi UI
  ke Compose/AndroidX tanpa alasan terukur dan persetujuan pemilik.**

Konsekuensi yang harus dipahami AI lain:
- Seluruh UI native ada terutama di `MainActivity.kt` (±6.000 baris,
  satu Activity, screen dibangun programatik — tidak ada layout XML
  untuk layar). File pendukung: `Theme.kt` (design system),
  `Dialogs.kt` (bottom-sheet custom), `Motion.kt` (animasi + bump
  nav), `DotCharts.kt`/`Charts.kt` (monitoring), `NavHitTest.kt`,
  `BackgroundPolicy.kt` (state machine background murni),
  `ServerService.kt`, `BootReceiver.kt`, `SafBridge.kt`, `Prefs.kt`,
  `PerfSupport.kt`, `CloudSupport.kt`, `BackupCrypto.kt`,
  `Compat.kt` (guard API baru: notification channel 26, FGS type 29,
  thermal 29, POST_NOTIFICATIONS 33).
- Ikon adalah vector drawable XML di `res/drawable/` (garis, bukan
  emoji). Tidak ada library ikon.
- R8 tidak diterapkan (pipeline d8 manual); pengecilan ukuran lewat
  profil Rust + satu APK universal yang tetap ±5,7 MiB.

### 3.5 Satu APK universal, minSdk 23

Arahan pemilik (2026-12-28): **satu aplikasi saja, universal di semua
versi Android** — tidak ada pilihan APK per-ABI untuk pengguna.

- Satu APK berisi tiga ABI: **arm64-v8a, armeabi-v7a, x86_64**.
  (x86 32-bit tidak termasuk; sangat langka, di luar pipeline.)
- **minSdk 23 (Android 6.0)** adalah lantai keras yang jujur:
  penyimpanan secret memakai Android Keystore AES-GCM yang butuh
  API 23; di bawah itu keamanan secret melemah dan ditolak. Jadi
  "semua versi Android" = Android 6.0+, bukan harfiah semua versi.
- targetSdk 34. Library native di-link pada NDK API 23
  (`NODEVA_NATIVE_API` di `scripts/build-release.sh`) agar benar-benar
  jalan di Android 6/7.
- `debuggable=false`, `allowBackup=false` (config + hash terenkripsi
  tidak keluar lewat backup Android; jalur resmi adalah
  Settings → Backup & restore).
- **7 permission**, tanpa izin storage:
  `INTERNET`, `ACCESS_NETWORK_STATE`, `FOREGROUND_SERVICE`,
  `FOREGROUND_SERVICE_DATA_SYNC`, `POST_NOTIFICATIONS`, `WAKE_LOCK`
  (opt-in "Keep CPU awake"), `RECEIVE_BOOT_COMPLETED` (opt-in
  auto-start, default OFF). Sengaja **tanpa**
  `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` — panduan baterai membuka
  halaman setting resmi sistem dan pengguna yang memutuskan.
- `usesCleartextTraffic=true` secara jujur karena web admin LAN
  default plain HTTP; auth tetap wajib kecuali website yang
  eksplisit ditandai public.


---

## 4. Layout monorepo

```
nodeva/
├── README.md                  dokumen ini
├── android/
│   ├── app/src/main/
│   │   ├── AndroidManifest.xml   package, minSdk 23, 7 permission
│   │   ├── java/com/nodeva/app/  Kotlin (lihat §3.4)
│   │   └── res/                  vector icon, tema, launcher
│   └── tests/                    BackgroundPolicyTest, BackupCryptoTest,
│                                 NavHitTestTest (dijalankan via scripts/)
├── engine/
│   ├── Cargo.toml / Cargo.lock
│   ├── src/
│   │   ├── main.rs            binary standalone (dev/smoke di PC)
│   │   ├── lib.rs, state.rs, config.rs, api.rs
│   │   ├── auth.rs            Argon2id, session, CSRF, rate limit
│   │   ├── files.rs, ids.rs, saf.rs, transfers.rs
│   │   ├── services/          manager, registry, lifecycle,
│   │   │                      configuration, health, events
│   │   ├── websites/          handler, mime, cache, routes
│   │   ├── media/             library, metadata, streaming,
│   │   │                      thumbnails, routes
│   │   ├── cloud/             manager, comparator, manifest,
│   │   │                      conflict, hash, backend, protocol,
│   │   │                      scheduler, routes
│   │   ├── backup.rs, perf.rs, tls.rs, jni_bridge.rs
│   │   └── …
│   ├── tests/                 integration test HTTP nyata
│   └── smoke-phase3.sh
├── web/
│   ├── index.html             shell web dashboard
│   ├── styles/nodeva.css      token Holst (sama dengan Theme.kt)
│   ├── scripts/nodeva.js      vanilla JS, tanpa framework/CDN
│   └── assets/
├── docs/                      arsitektur, API, user guide, performa,
│                              background, acceptance per fase, dll (§16)
└── scripts/
    ├── build-apk.sh           build debug manual (tanpa Gradle)
    ├── build-release.sh       build release universal + signing
    ├── test-background-policy.sh
    ├── test-nav-hittest.sh
    ├── bench-phase5.py, smoke-phase6.py
```

Catatan: folder `android/feature-*` dan `android/core` ada sebagai
kerangka modul; kode aplikasi yang hidup saat ini terkonsentrasi di
`android/app`. Folder `build/` adalah output build, bukan source.

Web dashboard **di-embed ke binary Rust** saat build — mengubah
`web/` berarti engine harus di-build ulang agar perubahan masuk APK.

---

## 5. Fungsi per modul & service

Ada **enam service** yang dikelola service manager, masing-masing bisa
di-start/stop/disable secara independen dari app native maupun web
dashboard. Lifecycle: `registered → disabled / starting → running →
stopping → stopped / error`. Service yang mati: route group-nya
menjawab 503 dan resource-nya dilepas (mis. File Server berhenti =
transfer aktif dibatalkan; Media berhenti = cache thumbnail
dibersihkan). Semua berbagi satu listener + runtime yang sama.
`active_connections` dihitung nyata per route group termasuk streaming
yang sedang berjalan. Per-service RAM/CPU **tidak dikarang** (satu
proses Rust bersama; API mengembalikan null + catatan).

Mem-`stop` service REST API tidak mengunci pengguna selamanya: kontrol
service + health + auth tetap bisa diakses untuk menyalakannya lagi.

### 5.1 File Server (SAF)

- Root penyimpanan: folder sandbox aplikasi
  (`Android/data/com.nodeva.app/files/shared`, bisa diakses via
  USB/Files app) **plus** folder yang dipilih pengguna lewat
  `ACTION_OPEN_DOCUMENT_TREE` (Storage Access Framework).
- Grant SAF bersifat persistable; banyak root sekaligus; tiap root
  bisa read-only; melepas root = `releasePersistableUriPermission`,
  isi folder tidak dihapus. Seluruh filesystem tidak pernah diekspos.
- Operasi: list (sort nama/ukuran/tanggal, search, pagination,
  breadcrumb), download streaming + HTTP Range, upload streaming ke
  file `.part` lalu rename (tidak pernah overwrite diam-diam —
  konflik nama jadi `nama (1).ext`), mkdir, rename, move, copy
  (termasuk lintas-root), delete. Batas upload default 2 GiB
  (dapat dikonfigurasi).
- ID file di API bersifat **opaque** (base64url); path mentah tidak
  muncul di URL. Anti path-traversal: canonicalize + penolakan symlink
  escape + nama tidak aman ditolak; ID palsu yang mencoba traversal
  menjawab 403.
- Mode read-only global dan per-root.
- UI native: browser root + folder, breadcrumb, sort, search, detail,
  rename/delete/mkdir untuk root path maupun SAF. UI web: file manager
  penuh (drag-and-drop upload dengan progress per file, destination
  picker, sadar read-only).

### 5.2 Static Website Hosting

- Banyak website, root dari SAF/path, slug unik tervalidasi, disajikan
  di `/sites/{slug}/` pada port yang sama.
- `index.html`, custom `404.html`, MIME lengkap (termasuk WASM dan
  font), ETag/Last-Modified conditional request (304), Cache-Control,
  streaming 64 KiB, Range, HEAD.
- Traversal/encoded-traversal/symlink escape ditolak; isolasi antar
  root site.
- **Default wajib login.** `public=true` adalah pilihan eksplisit
  per-site: file statis folder itu saja yang tanpa login, route admin
  tetap terautentikasi. Public ≠ terekspos internet.
- Statis saja: tidak ada PHP/Node/Python/shell.
- Site SAF ditambahkan dari app Android (picker); web dashboard jujur
  menyatakan hal itu.

### 5.3 Media Server

- Direktori media yang diotorisasi (SAF); browsing folder langsung
  (lazy, tanpa scan seluruh device), search rekursif bounded
  (batas kedalaman/scan/hasil + flag `truncated`), filter audio/video,
  sort nama/ukuran/tanggal/recent, pagination.
- `media_roots` kosong = tidak ada media (root file tidak otomatis
  diekspos sebagai media). Folder hilang/grant dicabut ditangani
  graceful.
- Streaming Range/seek dengan MIME benar; player native-controls di
  web; codec tidak didukung menampilkan pesan jelas. **Tanpa
  transcoding.**
- Thumbnail: belum ada generator (501 jujur); struktur cache bounded
  (batas item + byte, LRU, penghapusan stale, setting disable, di
  cache dir aplikasi) nyata dan teruji.

### 5.4 REST API

Lihat §7 dan kontrak penuh di `docs/API.md`.

### 5.5 Personal Cloud & sinkronisasi

Service keenam, opsional, local-first, bukan clone Nextcloud, memakai
ulang auth/service manager/transfer/web yang sama (tidak ada HTTP
server kedua).

- **Sync pair**: source + destination dari root SAF/path yang ada,
  arah device→NODEVA, NODEVA→device, atau dua arah; tiap pair punya
  enabled, last sync, conflict policy, deletion policy, kebutuhan
  jaringan.
- Mode: manual, scheduled (in-app selama FGS hidup; WorkManager stub
  terdokumentasi), otomatis hanya bila notifikasi perubahan provider
  bisa diandalkan.
- **Default manual dan non-destruktif.** Propagasi penghapusan hanya
  opsi advanced yang diaktifkan eksplisit + konfirmasi. Sync manual
  selalu **dry-run preview dulu** di UI native dan web.
- Comparator bertahap: metadata dulu, hash streaming SHA-256 hanya
  untuk kandidat yang berubah. Manifest per-pair JSONL atomik;
  manifest korup = abort, bukan overwrite. (BLAKE3 dipertimbangkan,
  tidak diadopsi.)
- Konflik tidak pernah di-overwrite diam-diam. Policy: ask (default,
  preserve both), keep local, keep remote, keep both, newest hanya
  bila timestamp bisa dipercaya. Konflik pending diselesaikan
  side-by-side di app/web; salinan konflik mempertahankan ekstensi.
- Keandalan: streaming, file temp di tujuan, atomic replace bila
  didukung dengan fallback aman, verifikasi integritas hash sebelum
  replace, **file asli tidak pernah dihapus sebelum pengganti
  terverifikasi**, cancel, retry backoff eksponensial bounded,
  recovery setelah network putus/restart, cleanup temp.
- Preferensi jaringan: Wi-Fi only / unmetered / any / local only;
  default Wi-Fi/unmetered.
- Prinsip penutup brief fase ini: *prioritaskan integritas data di
  atas jumlah fitur; sync yang sesekali menghilangkan file pengguna
  tidak dapat diterima.*

### 5.6 Web Dashboard (service)

Service yang menyajikan web admin (§10). Bisa dimatikan tanpa mematikan
API/file server.

### 5.7 Auth

- Password admin di-hash **Argon2id**. Hash disimpan terenkripsi
  Android Keystore AES-GCM di sisi Kotlin. Tidak ada kredensial
  hardcoded di repo.
- Login menghasilkan session token acak 256-bit, expiry 12 jam,
  logout/revoke nyata.
- Rate limit login: 5 kegagalan / 5 menit per IP → 429. Perbandingan
  token constant-time. Argon2 DoS dibatasi (concurrency bound).
- Cookie session untuk web + **CSRF token wajib untuk mutasi**
  cookie-auth; Bearer token exempt dari CSRF. Body JSON dibatasi
  64 KiB.
- Engine menolak mode LAN tanpa password ter-set.
- Log tidak pernah memuat password/token/secret/isi sensitif.

### 5.8 Transfer manager

- Semaphore konkurensi yang dapat dikonfigurasi (kelebihan → 503),
  flag cancel dicek per chunk upload/download, progress byte nyata,
  riwayat bounded 64 entri, fd dilepas, idle timeout per chunk,
  cleanup `.part` saat interrupted/cancel/oversize, `.part` basi
  dibersihkan saat startup.
- Pengaturan: max concurrent, max upload size, timeout.
- Upload tidak resumable (§2).

### 5.9 Always-on background

Foreground service (`ServerService`, tipe `dataSync`) **memiliki**
lifecycle server: server jalan saat app diminimize, layar mati, UI
ditutup, bahkan di-swipe dari Recents. Activity tidak memilikinya.

- Notifikasi persisten: status running, URL/IP LAN, service aktif,
  uptime via chronometer sistem (nol polling, nol spam `notify()` per
  detik; teks refresh hanya saat state/network/thermal berubah),
  quick action **Restart** dan **Stop server**, channel yang benar.
- State machine murni di `BackgroundPolicy.kt` (teruji 22/22):
  duplicate start = no-op, restart dari stopped = start, stop
  membersihkan flag desired-running lebih dulu; flag was-running
  persisten (commit sinkron) — terbunuh saat running → sticky restart
  menghidupkan lagi, server yang dihentikan manual **tidak pernah
  menghidupkan dirinya sendiri**; start gagal → retry bounded
  5/15/45 detik lalu notifikasi error keras, tanpa restart loop.
- **Auto-start after boot**: toggle default **OFF**, jalan setelah
  reboot + unlock pertama (config/Keystore credential-encrypted,
  bukan direct-boot), juga menangani `MY_PACKAGE_REPLACED` (update
  app). Penolakan FGS-start oleh Android/OEM (termasuk batas dataSync
  Android 15) → fallback notifikasi tap-to-start, bukan crash/loop.
- Wake lock opt-in default off, bounded 24 jam, dijelaskan di UI.
- Panduan baterai menampilkan status exemption dan membuka halaman
  setting resmi; NODEVA tidak mengubahnya dan tidak memaksa.
- Kontrol Start/Stop/Restart di Overview dan notifikasi; Background
  Operation Status di Overview + Settings termasuk error background
  terakhir.
- Detail: `docs/BACKGROUND.md`, checklist device di
  `docs/ALWAYS-ON-ACCEPTANCE.md` (belum terverifikasi penuh di HP).

### 5.10 HTTPS opt-in

- rustls TLS 1.2/1.3, sertifikat self-signed ECDSA P-256 digenerate
  lokal sekali (key disimpan 0600 di data dir privat), port **8443**,
  default **OFF**.
- Fingerprint SHA-256 sertifikat tampil di status API/UI untuk
  dicocokkan manual. Browser akan memperingatkan self-signed — itu
  normal; cocokkan fingerprint-nya.
- HTTP LAN tetap jalan berdampingan dengan peringatan eksplisit.
  HSTS sengaja tidak dipasang (self-signed + rotasi = hard-fail).
- Tidak ada kripto custom di mana pun.

### 5.11 Backup / restore konfigurasi

- Export/import via API + UI Settings. Secret di-strip rekursif (hash
  password tidak pernah masuk backup), enkripsi opsional dengan
  password pengguna (`BackupCrypto.kt`, teruji 26/26).
- Restore memvalidasi sebelum menerapkan; konfigurasi rusak tidak
  menimpa konfigurasi yang jalan.

### 5.12 Lite Mode, thermal, diagnostics

- **Lite Mode** fungsional: 1 worker Tokio, maks 2 transfer, cache
  dibagi 4, logging warn+, sync ditunda, status jarang.
- **Thermal awareness** (API 29+): level ≥2 konkurensi dibagi dua,
  level ≥3 sync ditunda + thumbnail pause, tidak pernah shutdown
  otomatis, peringatan di UI/notifikasi.
- **Diagnostics** native + web: PSS/RSS, thread, fd, cache, queue,
  thermal, uptime — diberi label measured vs estimate, tanpa RAM
  per-service karangan.
- Log terstruktur bounded (ring 512 entri), tanpa secret.

### 5.13 Lain-lain

- Perubahan jaringan (Wi-Fi putus/sambung) me-refresh IP/URL yang
  ditampilkan; IP LAN bisa berubah — UI menyarankan DHCP reservation
  di router agar stabil.
- Konfigurasi persisten: service enabled, definisi website, direktori
  media, batas cache/koneksi, pair sync — validasi + rollback saat
  mutasi gagal (teruji untuk sites).
- Remote mode adalah abstraksi yang tetap disabled kecuali
  dikonfigurasi dan diamankan secara eksplisit. Saat ini tidak ada
  tunnel/remote yang aktif.

---

## 6. Keamanan

Model ancaman: jaringan lokal semi-tepercaya; server tidak boleh
pernah terekspos ke internet tanpa konfigurasi + kontrol eksplisit.

- Loopback default; LAN hanya setelah enable eksplisit + peringatan;
  engine menolak LAN tanpa password.
- Auth wajib untuk semuanya kecuali website yang eksplisit public
  (file statis satu folder itu saja).
- Argon2id, session acak + expiry + revoke, rate limit, CSRF untuk
  mutasi cookie, Bearer exempt, constant-time compare.
- Path normalization/sandboxing, anti-traversal/symlink, ID opaque,
  validasi input, batas ukuran request/body/upload, header-read
  timeout (slowloris), batas koneksi saat accept, security header/CSP,
  error tidak membocorkan path/identifier/secret.
- Replay protection (nonce) pada endpoint sync.
- Secret di Keystore AES-GCM; `allowBackup=false`; backup config
  men-strip secret; tidak ada secret hardcoded di repo; log tanpa
  password/token/isi file.
- SAF hanya folder yang dipilih eksplisit pengguna; tidak ada izin
  storage.
- Residual yang diakui jujur (lihat `docs/RELEASE-REPORT.md`):
  website satu origin dengan admin; cleartext HTTP LAN berdampingan
  dengan TLS opt-in. **Jangan port-forward server ini ke internet.**

---

## 7. API ringkas

Kontrak penuh: **`docs/API.md`** (583 baris) — baca itu sebelum
mengubah endpoint. Konvensi: base `/api/v1`, error envelope
`{"error":{"code":…,"message":…}}`, ID opaque, mutasi cookie-auth
butuh header CSRF, Bearer tidak.

| Area | Endpoint |
|---|---|
| Auth | `POST /api/v1/auth/login`, `GET /api/v1/session`, `POST /api/v1/auth/logout` |
| Server | `GET /api/v1/health`, `GET /api/v1/status`, `GET /api/v1/roots`, `GET /api/v1/diagnostics` |
| Files | `GET /api/v1/files`, `GET /api/v1/files/{id}`, `GET /api/v1/download/{id}`, `POST /api/v1/upload?parent_id=&name=`, `POST /api/v1/directories`, `PATCH /api/v1/files/{id}` (rename/move/copy), `DELETE /api/v1/files/{id}` |
| Transfers | `GET /api/v1/transfers`, `POST /api/v1/transfers/{id}/cancel` |
| Logs | `GET /api/v1/logs` |
| Services | `GET /api/v1/services`, `GET /api/v1/services/{id}`, `POST /api/v1/services/{id}/start`, `POST /api/v1/services/{id}/stop` |
| Websites | `GET/POST /api/v1/sites`, `PATCH/DELETE /api/v1/sites/{id}`, sajian di `GET /sites/{slug}/…` |
| Media | `GET /api/v1/media`, `GET /api/v1/media/{id}/stream`, `GET /api/v1/media/{id}/thumbnail` (501, §2) |
| Cloud/sync | `GET /api/v1/cloud/status`, `POST /api/v1/cloud/pause`, `POST /api/v1/cloud/resume`, `GET/POST /api/v1/sync/pairs`, `GET/PATCH/DELETE /api/v1/sync/pairs/{id}`, `POST /api/v1/sync/pairs/{id}/start`, `POST /api/v1/sync/pairs/{id}/cancel`, `GET /api/v1/sync/pairs/{id}/manifest`, `GET /api/v1/sync/conflicts`, `POST /api/v1/sync/conflicts/{id}/resolve`, `GET /api/v1/sync/history` |
| Backup | `POST /api/v1/backup/export`, `POST /api/v1/backup/import` |
| Legacy Phase 1 | `/api/health`, `/api/login`, `/api/logout`, `/api/status`, `/api/files`, `/api/download`, `/api/upload`, `/api/mkdir`, `/api/rename`, `/api/delete`, `/api/logs` — tetap bekerja, jangan dihapus tanpa keputusan |

Endpoint sync untuk klien masa depan didokumentasikan di
`docs/SYNC-PROTOCOL.md`.


---

## 8. UI / UX — design system

UI NODEVA berevolusi lewat kritik screenshot pemilik. Urutan
pelajarannya penting (§14): identitas awal graphite/green/amber
diganti total oleh palet **Holst** (rc.2) karena pemilik "kurang sreg
sama UI-nya" walau fungsi "overall sudah perfect"; lalu dialog stok
Android 2015 diganti (rc.3), bottom nav bump + folder Services +
monitoring dot-matrix (rc.3), bug nav diperbaiki + dots dirapatkan
(rc.4), folder-open + hero detail (rc.5), dan section "teks surat"
dirombak jadi kartu/grid/chip (rc.6). **Aturan mainnya: fungsi jangan
regresi, presentasi yang dirombak; screenshot HP pemilik memutuskan.**

### 8.1 Palet Holst (token aktual dari `Theme.kt`)

Referensi pemilik: `#0D1B2A`, `#1B263B`, `#415A77`, `#778D7A`,
`#D4C4A8`, `#F4F1DE`. Token yang sama dipakai web
(`web/styles/nodeva.css`) — ubah satu, ubah dua-duanya.

| Token | Dark | Light | Peran |
|---|---|---|---|
| `bg` | `#0D1B2A` | `#F4F1DE` | base |
| `surface` | `#1B263B` | `#FBF8EC` | permukaan |
| `raised` | `#22314A` | `#FFFDF4` | kartu |
| `inset` | `#122336` | `#E9E2CC` | input, well chart/list |
| `pressed` | `#2A3D5C` | `#E2D8BE` | state tekan |
| `line` | `#2E4059` | `#D8CBAE` | border/divider |
| `ink` | `#F4F1DE` | `#0D1B2A` | teks utama |
| `dim` | `#C9D6E6` | `#33475F` | teks sekunder (kontras dinaikkan rc.3) |
| `steelBlue` | `#415A77` | `#415A77` | aksen mentah |
| `sage` | `#778D7A` | `#778D7A` | aksen mentah |
| `sand` | `#D4C4A8` | `#D4C4A8` | aksen mentah |
| `sageTint` | `#2A3B33` | `#DCE5D8` | latar chip sage |
| `sandTint` | `#3A3428` | `#EFE3CB` | latar chip sand |
| `steel` (teks) | `#8FA8C4` | `#415A77` | turunan aman-teks |
| `green` (teks) | `#9DB4A2` | `#47604E` | sage aman-teks |
| `greenDeep` | `#778D7A` | `#47604E` | fill tombol primary |
| `onGreen` | `#0D1B2A` | `#F4F1DE` | teks di atas primary |
| `amber` | `#E0B36A` | `#8A5A12` | warning |
| `red` | `#E88A7A` | `#9E3426` | destructive/error |

Nama field legacy (`green/greenDeep/steel/amber/red/onGreen`)
dipertahankan karena semua layar mereferensikannya; nilainya sekarang
turunan Holst yang aman-teks. Kontras terhitung (WCAG): teks utama
4,87–15,31, semua AA untuk teks normal.

Lapisan permukaan: `bg → surface → raised → inset → pressed`
(soft layered). Skala radius 4/8/12/16/20/24; kartu radius 20,
sheet radius 28, pill untuk aksi primary/tab/badge. **Tanpa gradien,
tanpa glassmorphism** di app ini. Tipografi: sans sistem
(`sans-serif-medium` untuk bold/semibold feel tanpa file font),
monospace untuk nilai/path/angka yang dipindai, eyebrow section label
12sp uppercase letter-spacing 0.16 dengan dot sage.

### 8.2 Aturan warna aksen (klarifikasi pemilik, keras)

Warna aksen per-service **hanya** untuk bagian folder-nya: tab folder
+ tile ikon. Background, permukaan kartu, teks, bottom nav, dialog —
palet Holst tetap persis. Jangan menjadikan tiap service tema warna
sendiri di seluruh kartu/layar.

Aksen folder per service (turunan Holst, dari `serviceAccent()`):

| Service | Aksen |
|---|---|
| File Server | `#778D7A` sage |
| Websites | `#D4C4A8` sand |
| Media | `#8FA8C4` steel light |
| REST API | `#9DB4A2` sage light |
| Personal Cloud | `#C9B48F` sand deep |
| Dashboard | `#5B7A99` steel mid |

Referensi visual pemilik (bump nav neon, folder neo-brutalist
kuning/pink, dashboard dot oranye) selalu **diterjemahkan** ke Holst,
tidak disalin mentah. Referensi menentukan bentuk/gerak; palet tetap.

### 8.3 Bottom navigation — bump nav

Enam tab: **Overview, Services, Files, Network, Activity, Settings**
(ikon vektor garis). Bar navy/cream sesuai tema dengan "hill"/bump
organik yang **meluncur spring** mengikuti tab aktif; ikon aktif di
dalam lingkaran terangkat (sage/sand/steel Holst) menonjol di atas
bar; label hanya untuk tab aktif; enam tab tetap muat dan terbaca di
layar sempit; target sentuh ≥48dp; content description; reduced-motion
= pindah instan. Sub-layar service (Websites/Media/API/Cloud/
Dashboard) membuat tab Services tetap aktif.

> **Pelajaran bug rc.3 (jangan diulang):** tombol bawah tidak bisa
> dipencet di HP pemilik. Root cause persis: `BumpNavView.onMeasure`
> mengatur ukuran bar sendiri (88dp) tapi **tidak pernah mengukur
> child touch target-nya**, sehingga child di-layout pada ukuran
> terukur **0×0** — keenam tab harfiah tidak punya area sentuh. Bukan
> overlay, bukan z-order. Fix rc.4 tiga lapis: (1) target diukur
> `EXACTLY` seukuran bar di `onMeasure`; (2) `onLayout` mem-pin target
> ke full bounds bar; (3) fallback hit-test `onTouchEvent` di bar
> (hanya tercapai bila child tidak mengonsumsi, jadi tidak dobel).
> Geometri diekstrak murni ke `NavHitTest.kt`, teruji 19/19 di VM
> (`scripts/test-nav-hittest.sh`): centre tiap tab, boundary, luar
> area, bounds men-tile lebar penuh tanpa gap, aturan 48dp.
> **Setiap custom ViewGroup baru wajib mengukur child-nya dan
> diaudit hit-test-nya.**

Dekor (snackbar pill, chart, progress, ghost animasi) dikunci
`isClickable=false`/`isFocusable=false` — tidak boleh menelan
sentuhan.

### 8.4 Services — grid folder + folder-open transition

- Headline besar "Your services. Your rules." + **grid 2 kolom kartu
  folder-tab** (bahasa neo-brutalist diterjemahkan ke Holst): tab
  folder berwarna aksen nongol di atas kartu (sudut atas rounded
  saja), tile ikon solid, metadata status nyata di samping ikon
  (RUNNING/STOPPED + jumlah folder/site/koneksi), nama service bold
  besar, border tebal + hard offset shadow yang menyusut saat ditekan
  (press feedback brutalist), stagger masuk.
- Switch enable/disable **di kartu** menggantikan tombol
  Disable/Configure berulang. Semantik: server jalan → switch
  start/stop live; server berhenti → enable/disable untuk start
  berikutnya. State disabled: desaturasi, tab abu.
- Tap kartu membuka detail/config service itu.
- **Folder-open transition** (rc.5): ghost kartu mengembang ±360ms ke
  posisi hero detail, tab folder terangkat dan miring seolah terbuka,
  tile ikon ikut terbang, hero asli mengambil alih, konten stagger
  masuk. Back menjalankan animasi reverse (hero mengecil balik ke
  grid). Ghost dekor murni: tidak clickable/focusable, sentuhan
  tembus, selalu di-remove saat animasi selesai/batal.
  Reduced-motion = pindah instan.
- **Detail hero** sama untuk keenam service: tab folder + tile ikon
  membawa aksen service (warna hanya di situ), nama besar, status
  pill nyata (LIVE/STOPPED + enabled/running), deskripsi, kartu
  metrik nyata dua per baris (per-service: shared folders, sites
  enabled, thumbnails, base URL/sessions, URL/access, sync mode;
  plus connections dan health asli dari engine). Row label-nilai
  datar redundan dihapus. Empty state (mis. Websites kosong) kartu
  ramah berikon, bukan teks telanjang.

### 8.5 Overview — kartu, grid, chip, collapsible (anti "teks surat")

Kritik pemilik rc.5→rc.6: section Overview bertumpuk row label-nilai +
paragraf panjang "kek teks surat". Pola penggantinya, yang sekarang
berlaku di seluruh app (**nol `kvRow` tersisa**):

- Tiap section jadi komposisi visual: kartu soft-layered, **grid
  metrik 2 kolom** (ikon vektor + label kecil + nilai besar terbaca +
  sub), status chip/pill semantik (running sage, stopped muted,
  warning sand), service jadi **mini folder-chip grid 3 kolom** (tile
  aksen, nama bold, dot status berdenyut saat running, tap membuka
  service), storage angka free besar + chip % used + dot-bar,
  performance kartu Diagnostics yang mengundang tap, transfers empty
  state visual + kartu progress untuk transfer aktif.
- Paragraf penjelasan panjang dipangkas jadi helper satu baris atau
  **collapsible info** ("Why it can still be killed", dll) — informasi
  penting (battery kill, path sandbox, root butuh restart) tetap bisa
  diakses, tidak hilang, tidak mendominasi layar. Path panjang jadi
  chip mono dengan tombol Copy.
- Pola sama diterapkan ke Network, Activity, Settings, Diagnostics,
  Cloud overview, endpoint API (kartu method-chip), sheet detail file
  dan preview backup.

### 8.6 Live monitoring — dot-matrix premium

Referensi pemilik: dashboard AIoT kartu hitam, visual titik-titik,
angka dot-matrix. Diterjemahkan ke Holst (dots cream/sage/sand di atas
navy; aksen hangat sand terbatas, bukan oranye neon).

- Kartu bernomor **01 CPU / 02 RAM / 03 NETWORK / 04 STORAGE** di
  Overview + Diagnostics.
- **Ring gauge spherical**: 96 dots (rc.4; awalnya 72) dengan shadow +
  base + highlight cream, ukuran dots "bernafas" mengikuti fase
  kedalaman sehingga terasa torus/3D, shimmer pelan ±26 detik hanya
  saat terlihat.
- **Angka metrik dot-matrix 5×7 asli** (digambar dari dots, bukan font).
- History chart kolom dots **72×17** (CPU/RAM) dan waveform network
  **72×21** — dots kecil dan rapat (kritik rc.3: terlalu besar/
  renggang, terutama network), history diinterpolasi ke semua kolom
  sehingga waveform jadi garis dots kontinu (download naik di atas
  garis tengah, upload turun di bawah), puncak berwarna sand.
- Storage dot-bar **72×3**.
- **Telemetri selalu asli**: CPU dari `/proc/stat` delta (fallback CPU
  proses, scope dilabeli jujur di UI), RAM dari MemoryInfo + PSS app,
  network up/down dari TrafficStats delta, storage dari StatFs.
  Nilai tak terbaca = gap/n/a, tidak pernah diisi angka karangan.
  Sampling hanya saat layar monitoring terlihat, piggyback poll yang
  ada, pause di background, jumlah dots bounded, reduced-motion
  mematikan interpolasi + shimmer.
- Web dashboard memakai bahasa dots yang sama untuk counter engine
  (koneksi naik, transfer turun); CPU/RAM device tidak di-chart di web
  karena engine tidak melaporkannya — dilabeli sebagai itu.

### 8.7 Dialog — bottom-sheet custom, nol komponen stok

Kritik pemilik rc.2: dialog "New password" masih AlertDialog stok
kotak abu-abu tombol teal "kek aplikasi android 5 tahun 2015".
Sekarang **semua** dialog adalah komponen custom NODEVA
(`Dialogs.kt`):

- Bottom-sheet radius 28, grab handle, scrim, animasi naik/fade
  ±230ms, input inset + label/helper/validasi inline, **show/hide
  password**, autofocus + sheet naik mengikuti keyboard, tombol pill
  primary sage + secondary ghost, varian destructive merah jelas.
- Dialog destruktif tidak bisa dismiss sembarangan (scrim/Back
  ditolak, harus Cancel eksplisit). Form sheet tetap terbuka saat
  error validasi. Choice sheet radio custom.
- Toast stok → snackbar pill custom. ProgressBar/CheckBox stok →
  custom. Bukti grep yang dijaga: `AlertDialog|Toast.makeText|
  ProgressBar(|CheckBox(` di seluruh app = hanya komentar.
- **Audit setiap permukaan yang bisa disentuh, dialog termasuk** —
  redesign layar saja tidak cukup; komponen stok yang tersisa akan
  ketahuan pemilik.

### 8.8 Motion system

Interaktif dan hidup, tapi ringan dan hemat baterai:

- Transisi antar layar fade/rise/scale halus; kartu/list stagger
  masuk; press feedback tombol/kartu (scale/shadow menyusut); switch
  beranimasi; status pill/dot running berdenyut (pulse); nilai angka
  **count-up** saat berubah; dot-bar storage terisi beranimasi;
  collapsible expand/collapse smooth + chevron rotate; refresh
  transfers ikon spin custom; empty state ikon bob halus; skeleton
  rows saat loading; bump nav spring (§8.3); folder-open (§8.4).
- Implementasi: `ValueAnimator`/Canvas custom ringan, tanpa library
  animasi berat. Hormati animator duration scale sistem dan
  reduced-motion. Animasi pause saat window tidak visible/background.
  Jaga frame budget di HP kentang; animasi tidak boleh memblokir
  sentuhan atau mengorbankan fungsi.

Catatan rc.7: semua warna kini resolve lewat `Palette` di
`Theme.kt` (termasuk nav, folder shadow/stroke, aksen service/tab,
shadow/highlight dots) — tidak ada literal hex di file UI lain, dan
token web (`--dim` dark `#C9D6E6`, light `#33475F`, plus
`--sand-tint`/`--red-tint`/`--nav-bar`) sama persis dengan native.
Ukuran teks snap ke skala 10/11/12/13/15/17/20/24/28sp dan radius ke
8/12/16/20/28/pill di `tv()`/`box()`, jadi call site tidak bisa
menggeser hierarki. Switch adalah `NodevaSwitch` Canvas custom
(tap/drag, 64×48dp, node aksesibilitas checkable; perubahan
programatik tidak memicu listener). Monitoring menginterpolasi
sepanjang periode poll (2 detik / 5 detik Lite) menuju nilai
terukur berikutnya — gerakan kontinu tanpa mengarang data; skala
network memakai hysteresis (naik cepat, turun lambat) dan chart
punya label sumbu minimal `history → now` plus contentDescription
dinamis berisi nilai saat ini. Navigasi direction-aware (masuk dari
arah perjalanan tab), header membawa strip konteks layar, Overview
punya hero status, Activity punya filter severity, Files punya
selection mode long-press, Network menampilkan traffic live dari
poll telemetri yang sama.

### 8.9 Aksesibilitas & anti-AISLOP

- Target sentuh ≥48dp, content description pada kontrol penting,
  kontras AA (§8.1), dark + light dua-duanya terbaca, reduced-motion
  dihormati.
- Anti-AISLOP (aturan pemilik): UI tidak boleh terlihat seperti output
  AI generik — tanpa gradien ungu-biru, grid kartu rounded generik,
  blob, pill badge dekoratif tanpa fungsi, emoji sebagai ikon,
  glassmorphism asal, ilustrasi oversized, statistik dekoratif.
  Bahasa desain diturunkan dari artefak domain (folder, dot-matrix
  instrumen, panel kontrol infrastruktur) + palet Holst.
- Ikon selalu vektor garis dari `res/drawable/`; tidak ada emoji ikon.

---

## 9. UI layar per layar

Satu Activity; screen dibangun programatik; header brand + status pill
di atas; bump nav di bawah (§8.3). Poll status berkala hanya saat app
di foreground, interval menyesuaikan layar; perubahan jaringan
me-refresh URL/IP.

### Setup (pertama kali)
Buat password admin (atau generate dan catat), keputusan LAN
(off default, peringatan bila diaktifkan), lalu Start server.
Sheet password custom dengan helper minimum 8 karakter + toggle
Show/Hide.

### Overview
Header NODEVA + tagline + status pill STOPPED/RUNNING. Live monitoring
dot-matrix (§8.6). Section kartu (§8.5):
- **Background operation**: headline state + chip RUNNING/STOPPED
  berdenyut, grid metrik (server state, battery, auto-start, keep CPU
  awake), error terakhir sebagai kartu warning, switch auto-start
  ringkas, tombol battery settings, collapsible "Why it can still be
  killed".
- **Status**: grid 8 metrik (access, port, uptime, sessions, requests,
  thermal, Lite Mode, read-only) dengan tone semantik.
- **Services**: mini folder-chip grid 3 kolom + metrik websites/media
  folders.
- **Storage**: free space besar count-up, chip % used, dot-bar,
  shared roots/active transfers, chip path sandbox + Copy, collapsible
  info restart.
- **Performance**: kartu Diagnostics (tap) + ringkasan thermal/Lite
  nyata.
- **Transfers**: empty state visual atau kartu progress + Cancel pill
  ≥48dp, refresh chip spin custom.
- Kontrol Start/Stop/Restart server.

### Services
Grid folder 2 kolom (§8.4). Tap → folder-open ke detail:
- **File Server** → mengarah ke Files.
- **Websites**: hero + daftar site (slug, URL preview, public/enabled,
  edit/hapus dengan konfirmasi; menandai public butuh konfirmasi
  eksplisit), tambah site via SAF picker atau buat site sandbox
  `shared/www`, empty state berikon.
- **Media**: hero + direktori media (tambah via SAF, hapus dengan
  konfirmasi), setting thumbnail/cache, chip URL browse/play.
- **REST API**: hero + base URL, sessions, endpoint sebagai kartu
  method-chip.
- **Personal Cloud**: hero + ringkasan sync, daftar pair (arah,
  policy, last sync), tambah/edit pair (choice row), **dry-run
  preview** sebelum sync (statistik plan, yang destruktif ditandai),
  konflik side-by-side untuk diselesaikan, pause/resume, hapus pair
  dengan konfirmasi.
- **Dashboard**: hero + section "Open the panel" (URL + copy/open) +
  "Inside the panel" (icon row isi panel) + disclosure offline.

### Files
Daftar root (sandbox + SAF) dengan badge read-only/writable, info
storage root, tambah folder via SAF picker, lepas root. Browser
folder: breadcrumb pill, search, sort, list/grid, detail file sebagai
sheet (aksi rename/move/copy/delete sesuai izin root), mkdir, upload/
download native sejauh didukung, transfer terlihat di Overview.
Perubahan root berlaku ke web/API setelah server restart — dinyatakan
di UI.

### Network
Kartu access (loopback/LAN), URL server chip mono + Copy, interface
chips, IP/port, status HTTPS + fingerprint bila aktif, saran DHCP
reservation, diagnostics jaringan collapsible.

### Activity
Metrik ringkasan (events/warnings/errors/server) + log card per event
dari ring log engine, empty state. Log tidak memuat secret.

### Settings
Grouping kartu soft-layered, row ikon + judul + nilai/chevron/switch,
helper ringkas + collapsible info (bukan wall-of-text):
- Server & koneksi (LAN, port, HTTPS opt-in + fingerprint, read-only).
- Background (auto-start after boot, keep CPU awake, battery guidance,
  status background + error terakhir).
- Security (ganti password via sheet custom, sessions).
- Performance (Lite Mode, batas transfer/upload/timeout, cache).
- Backup & restore (export/import, enkripsi opsional).
- Appearance (dark/light), About (versi).

### Diagnostics
Semua section grid metrik: engine/app memory (PSS/RSS), thread, fd,
cache, queue sync, thermal, uptime, kartu storage dot-bar, chip
service aktif, kartu error, log card, monitoring dot-matrix (§8.6).
Measured vs estimate dilabeli.

---

## 10. Web dashboard

Vanilla HTML/CSS/JS (`web/index.html`, `web/styles/nodeva.css`,
`web/scripts/nodeva.js`), **tanpa CDN/framework**, embedded di binary
Rust, bekerja offline di LAN. Token Holst dark+light sama dengan app
native.

- Login (cookie session + CSRF), tab **Overview / Files / Services /
  Websites / Media / Cloud**.
- Overview: status strip + chart dots dari counter engine nyata
  (koneksi/transfer); CPU/RAM device tidak dikarang.
- Files: file manager penuh — roots/breadcrumb, sort/search/load-more,
  upload picker + drag-drop dengan progress XHR, mkdir/rename/delete/
  move/copy, daftar transfer + cancel, sadar read-only.
- Services: start/stop tiap service. Websites: CRUD (site SAF jujur
  ditambahkan dari app Android). Media: browse/search/filter/sort +
  player native-controls + pesan codec tidak didukung + placeholder
  vektor thumbnail. Cloud: pair, dry-run, konflik side-by-side.
- Activity log. Refresh frekuensi rendah (±12 detik) hanya saat tab
  aktif dan halaman visible. Keyboard accessible, responsif.
- Bahasa dots disamakan dengan native (§8.6); grid web 80×21 dengan
  interpolasi yang sama.


---

## 11. Build, signing, install

### 11.1 Toolchain

- JDK 17, Rust dengan target Android `aarch64-linux-android`,
  `armv7-linux-androideabi`, `x86_64-linux-android`, NDK r27,
  Kotlin compiler (`kotlinc`), Android SDK platform 34 +
  build-tools 34.0.0.
- Pipeline manual **tanpa Gradle**:
  `cargo (3 ABI) → kotlinc → aapt2 compile/link → d8 → zipalign →
  apksigner`.
- Env yang dihormati script: `ANDROID_SDK` (default `~/android-sdk`),
  `NDK_BIN`, `KOTLINC`, `NODEVA_NATIVE_API` (default 23).

### 11.2 Build debug (pengembangan)

```bash
scripts/build-apk.sh        # -> build/nodeva.apk (debug-signed)
```

Debug-signed hanya untuk sideload tes; bukan untuk distribusi dan
tidak bisa update di tempat ke/dari release-signed (signature beda).

### 11.3 Build release universal

```bash
# Kredensial signing diberikan lewat environment oleh pemilik.
# JANGAN menulis nilai rahasia apa pun ke repo/dokumen/chat.
export NODEVA_KEYSTORE=<path-ke-keystore>
export NODEVA_KS_PASS=<dari-pemilik>
export NODEVA_KEY_ALIAS=<alias>
export NODEVA_KEY_PASS=<dari-pemilik>
scripts/build-release.sh    # -> build/release/nodeva-<versi>-universal.apk
```

- Script membaca `versionName` dari `AndroidManifest.xml` untuk nama
  APK, menolak jalan tanpa env signing lengkap, dan **tidak pernah
  menggenerate keystore**.
- Signing: release key khusus NODEVA (RSA 4096, CN=NODEVA, O=Ariiq,
  C=ID), skema v1+v2+v3. Fingerprint sertifikat SHA-256:
  `eaebec5c6b784b1db9f82a37edbdf7bf7ae18259b801dc23dc4dd17f342704ad`
  — build rc berikutnya harus menunjukkan fingerprint yang sama agar
  update di tempat bisa.
- Keystore + file kredensial dipegang dan di-backup **pemilik** di
  luar repo, tidak pernah masuk source zip, tidak pernah dibagikan.
  Tanpa keystore itu, update berikutnya tidak bisa ditandatangani
  dengan identitas yang sama. AI lain: jangan meminta, membaca, atau
  mereproduksi nilai kredensial; cukup minta pemilik menyetel env.
- Verifikasi setelah build: `apksigner verify --verbose --print-certs`
  dan badging (`aapt dump badging`): package, versionCode/Name,
  minSdk 23, targetSdk 34, tiga ABI, 7 permission, `debuggable=false`.

### 11.4 Menjalankan engine di PC (pengembangan)

```bash
cd engine
NODEVA_ADMIN_PASSWORD='<pilih-sendiri>' cargo run --release
# web admin: http://127.0.0.1:8787/   login: admin
```

Tanpa `NODEVA_ADMIN_PASSWORD`, password acak digenerate dan dicetak
sekali. Flag: `--lan` bind 0.0.0.0, `--read-only` memblokir write.
Mode ini untuk dev/smoke test; SAF dan fitur Android lain hanya ada
di app.

### 11.5 Install / update di HP

1. Salin APK universal ke HP, buka file-nya.
2. Izinkan "install from this source" untuk aplikasi yang membuka.
3. Bila Play Protect bertanya, pilih "Install anyway"/"Tetap install"
   (normal untuk APK sideload di luar Play Store).
4. **Upgrade dari build debug Phase 1–5: uninstall dulu** versi debug
   (signature beda, Android menolak update lintas signature).
   Upgrade antar-rc release-signed: install di tempat, data tetap.
5. Buka NODEVA, buat akun admin (atau generate password dan catat),
   putuskan akses LAN, lalu Start server.
6. Dari device lain di Wi-Fi yang sama, buka URL di Overview dan login.
7. Opsional: Services → Websites tambah folder site; Services → Media
   tambah folder media; Files tambah root SAF. Site private sampai
   ditandai public secara eksplisit.

---

## 12. Testing & verifikasi

Jalankan sebelum mengklaim selesai; laporkan angka aktual, jangan
mengarang hasil tes.

```bash
cd engine && cargo test --release     # unit + integration HTTP nyata
scripts/test-background-policy.sh     # state machine background
scripts/test-nav-hittest.sh           # geometri hit-test bump nav
node --check web/scripts/nodeva.js    # sintaks JS web
```

Cakupan yang sudah ada (per rc.7):
- **Rust 104/104**: Argon2id roundtrip, session expiry, rate limiter,
  traversal/symlink escape, range parsing, CSRF, konflik, transfer
  limit/cancel/idle timeout, read-only, lifecycle gating semua
  service (termasuk API-stop tidak mengunci), website
  serve/MIME/ETag-304/custom-404/public-vs-auth/traversal/Range/HEAD,
  CRUD slug invalid/duplikat/rollback, media
  list/filter/search/stream-Range/thumbnail-501, sync (first sync,
  dua arah, rename, deletion policy, conflict resolve, cancel di
  tengah copy, restart recovery, 2.000 file, file streaming 16 MiB,
  manifest invalid, replay nonce), backup roundtrip, TLS handshake +
  fingerprint, start/stop berulang (menangkap deadlock lama).
- **BackgroundPolicy 22/22**, **NavHitTest 19/19**,
  **BackupCrypto 26/26**.
- Smoke standalone: `engine/smoke-phase3.sh`,
  `scripts/smoke-phase6.py` (setup segar → sync conflict → backup →
  16 klien konkuren → TLS).
- Grep kebersihan UI: nol komponen stok
  (`AlertDialog|Toast.makeText|ProgressBar(|CheckBox(` selain
  komentar), nol `kvRow` tersisa.
- Build release exit 0 + signature/badging terverifikasi (§11.3).

Yang **tidak** bisa diverifikasi dari VM dan harus dinyatakan jujur:
rendering dan sentuhan di HP pemilik, SAF picker/grant provider nyata
(Downloads/SD/cloud), OEM battery kill, boot auto-start, notifikasi
layar kunci, RAM/CPU/baterai/thermal/soak device, keterbacaan di layar
sempit, glide animasi terasa mulus atau jank. Checklist device ada di
`docs/RELEASE-REPORT.md`, `docs/BACKGROUND.md`,
`docs/PERFORMANCE.md`. Preview HTML redesign adalah mock berlabel data
contoh, bukan klaim tampilan device.

---

## 13. Konvensi pengembangan (untuk AI lain)

Aturan ini berasal dari arahan pemilik dan pelajaran tiap fase.
Melanggarnya = regresi, walau kode "berhasil".

1. **Extend, jangan rebuild.** Selalu lanjutkan implementasi yang ada;
   jangan menulis ulang proyek/modul yang bekerja tanpa alasan teknis
   terukur. Server logic Rust tidak disentuh untuk pekerjaan UI.
2. **Jangan menimpa APK lama.** Tiap rilis file baru
   (`nodeva-<versi>-universal.apk`); APK fase/rc sebelumnya tetap ada.
   Naikkan `versionCode` + `versionName` di manifest tiap rilis.
3. **Satu APK universal** (§3.5). Jangan kembali ke APK per-ABI untuk
   pengguna. Lantai Android 6.0 dinyatakan jujur.
4. **Screenshot HP pemilik adalah bukti final UI.** Struktur/signature
   terverifikasi bukan klaim "jalan di HP". Nyatakan yang belum dites
   di device di setiap delivery.
5. **Jangan fabrikasi** benchmark, telemetri, RAM/CPU per-service,
   atau hasil tes. Target dilabeli target; yang tak terbaca tampil
   n/a/gap. Ukur di device nyata sebelum mengklaim angka device.
6. **Keamanan tidak ditawar:** loopback default, LAN eksplisit +
   peringatan, auth wajib, tidak ada tunnel/port-forward/DNS otomatis,
   tidak ada secret hardcoded, log tanpa secret, SAF hanya folder
   pilihan pengguna, jangan ekspos server unauthenticated ke internet.
7. **Palet Holst tetap; aksen hanya di folder/tile** (§8.2).
   Referensi visual diterjemahkan, tidak disalin mentah warnanya.
8. **Nol komponen stok** (§8.7) dan **nol row "teks surat"** (§8.5).
   Audit semua permukaan sentuh termasuk dialog, toast, spinner,
   overlay animasi.
9. **Custom ViewGroup wajib mengukur child + audit hit-test** (§8.3).
   Dekor non-clickable. Setiap overlay baru harus membuktikan tidak
   memblokir sentuhan.
10. **Animasi hidup tapi ringan** (§8.8): Canvas/ValueAnimator, pause
    di background, reduced-motion, tanpa library berat, tanpa jank
    yang mengorbankan fungsi.
11. **Data sync tidak boleh hilang** (§5.5): dry-run dulu, konflik
    tidak pernah overwrite diam-diam, hapus hanya opt-in eksplisit,
    asli tidak dihapus sebelum pengganti terverifikasi.
12. **Jujur soal yang belum ada:** thumbnail 501, WorkManager stub,
    upload tidak resumable, gzip tidak ada — dinyatakan di UI/docs,
    bukan disembunyikan atau diklaim ada.
13. **Jangan push/publish tanpa izin pemilik** (repo, Play Store).
    Debug-signed vs release-signed dibedakan jujur di tiap delivery.
14. **Baca dokumen fase sebelum mengubah area itu** (§16), dan baca
    kode aktual sebelum mengklaim perilaku — dokumen lama bisa
    tertinggal dari kode (mis. label versi basi pernah ditemukan).
15. Delivery yang baik: sebutkan file APK + ukuran + versi + minSdk +
    ABI + signature sama/tidak, apa yang berubah, hasil tes aktual,
    dan limitasi/belum-terverifikasi. Singkat, konkret, tanpa
    corporate-speak.

---

## 14. Riwayat versi

Semua fase dibangun bertahap dalam sesi-sesi terpisah dengan gerbang
persetujuan pemilik; fungsi tidak pernah dirombak ulang dari nol.

| Versi | Isi |
|---|---|
| Phase 1 (0.1.0) | Fondasi: Rust engine Axum/Tokio, Argon2id + session + rate limit, file server sandbox streaming/Range/upload anti-overwrite, web admin vanilla embedded, Kotlin app + foreground service, loopback default, LAN eksplisit, Keystore AES-GCM. |
| Phase 2 (0.2.0) | File manager nyata: SAF multi-root + fd bridge (tanpa copy ke internal), API `/api/v1` opaque ID + CSRF, sort/search/pagination, transfer manager (cancel/progress/limit), web file manager drag-drop. |
| Phase 3 (0.3.0) | Service manager lifecycle, static website hosting `/sites/{slug}/`, media server direct-play Range, REST API diperluas, web dashboard bertab. |
| Phase 4 (0.4.0) | Personal Cloud sync: pair, dry-run, manifest, konflik side-by-side, deletion opt-in, scheduled in-app, protokol klien masa depan. |
| Phase 5 (0.5.0) | Performa terukur (VM): buffer 128 KiB dari data, deadlock start ditemukan+diperbaiki, Lite Mode, thermal, diagnostics, audit dependensi. Sempat ada APK per-ABI — dibatalkan arahan universal. |
| Always-on (0.6.0) | FGS memiliki lifecycle, notifikasi persisten + Restart/Stop, state machine recovery, boot auto-start opt-in default OFF, panduan baterai. |
| Phase 6 / rc.1 (1.0.0-rc.1) | Finalisasi: satu APK universal, minSdk 23, release-signed key baru, HTTPS opt-in rustls, backup/restore config, hardening keamanan. Label jujur: release candidate. |
| rc.2 | Redesign UI total ke palet Holst (dark/light, soft layered, pill), live monitoring chart telemetri asli, web disamakan tokennya. |
| rc.3 | Kritik pemilik: dialog stok 2015 → bottom-sheet custom semua; Settings dirapikan; bump bottom nav beranimasi; Services grid folder-tab; live monitoring dot-matrix ring spherical. |
| rc.4 | Fix bug nav tidak bisa dipencet (touch target 0×0, §8.3) + dots monitoring lebih kecil/rapat (72 kolom, waveform kontinu). |
| rc.5 | Folder-open transition + hero detail keenam service; detail tidak kosong datar lagi. |
| rc.6 | Overview anti-"teks surat": kartu/grid metrik/chip/collapsible + animasi interaktif; pola sama ke Network/Activity/Settings/Diagnostics/Cloud; nol `kvRow`. |
| rc.7 | Complete UI/UX polish: fondasi token satu tempat (nol hex di luar `Theme.kt`, token web disinkronkan persis), skala tipografi/radius terkunci, switch custom Canvas (komponen stok terakhir hilang; checkbox web jadi switch CSS), monitoring interpolasi kontinu antar-sampel + skala network hysteresis anti-jitter + sumbu history→now + contentDescription dinamis, transisi direction-aware, header konteks per layar, hero status Overview, filter severity Activity, selection mode Files (long-press), traffic live di Network, target sentuh aksi teks ≥48dp. Palet Holst tidak berubah. |
| rc.8 | Bugfix measure switch dari screenshot HP Ariiq: `NodevaSwitch` tanpa `onMeasure` terukur selebar row penuh (default View = ukuran spec AT_MOST), kolom teks ketindih ~0px dan wrap ratusan baris tak terlihat sehingga kartu Background operation/Services/Settings melar raksasa kosong. Fix: `onMeasure` fixed 64×48dp via `SwitchMeasure` murni (test VM 12/12, `scripts/test-switch-measure.sh`), layoutParams eksplisit di semua call site, audit semua custom view (DotChart/DotRing/DotBar dapat onMeasure, DotNumber/NodevaProgress menghormati spec). Press feedback diperhalus: tekan 170ms ease-in skala 0,978, lepas 340ms damped spring; folder shadow press 160/320ms; nol OvershootInterpolator tersisa. |
| rc.9 | Fokus Services dari screenshot Ariiq: (1) toggle switch selalu balik scroll ke atas — root cause `toggleService` memanggil `showScreen("services")` (shell + ScrollView baru scrollY=0 + entrance replay). Fix: toggle update kartu itu saja in-place (transisi warna tab/tile, label state/foot, alpha, hitungan header; optimistik + rekonsiliasi engine, gagal = revert), `showScreen` mengingat+memulihkan scroll per layar dan rebuild layar-sama tidak replay entrance (Websites/Files read-only/tema Settings/filter Activity/IP refresh ikut aman). (2) Folder-open dirombak smooth: snapshot kartu asli di-morph transform-only (430ms emphasised decelerate) ke rect hero asli yang sudah dibangun di bawahnya + crossfade 45% terakhir, press nyambung ke expand; Back morph balik ke kartu persis di posisi scroll semula. Ghost non-clickable, reduced-motion instan. |
| rc.10 | Ikon + logo redesign (Ariiq: harus nyambung fungsi, bukan huruf N polos): mark "phone-node hub" — siluet ponsel = device lama, konstelasi node di dalam membentuk N, node inti ber-ring = server core, dua node satelit di luar = device LAN yang dilayani. Adaptive icon vector (foreground/background navy Holst) + monochrome themed icon + fallback layer-list API 23–25 (inset diperkecil 18→4dp), ikon notifikasi disamakan, header in-app `BrandMarkView` Canvas geometri sama menggantikan tile "N", web dashboard logo SVG inline + favicon data-URI (`web/assets/nodeva-logo.svg`). Konsep ditolak: node-N saja (HP/server tak terbaca), folder stack (generik file), HP+signal (identitas lemah). Preview: `nodeva-icon-rc10-preview.png` (mask squircle/circle, monochrome, 144–36px, mock home screen dark/light). |

---

## 15. Known limitations & roadmap terbuka

Belum terverifikasi / belum ada (jangan diklaim sebaliknya):

- **Device**: install + setup + LAN dari device lain + SAF provider
  nyata + layar kunci/screen-off serving + aksi notifikasi + reboot
  auto-start + OEM kill + fingerprint HTTPS + resolve konflik sync di
  HP — sebagian sudah disentuh pemilik saat tes UI, checklist penuh
  belum tuntas. RAM/CPU/baterai/thermal/soak belum terukur.
- **Fitur belum ada**: generator thumbnail (501), WorkManager asli,
  upload resumable, gzip website, peer sync remote/desktop client,
  remote access/tunnel (sengaja off), Play Store release (butuh AAB +
  akun developer), x86 32-bit.
- **Residual keamanan diakui**: website satu origin dengan admin;
  HTTP LAN cleartext berdampingan TLS opt-in (§6).
- **Storage exhaustion** belum dites disk-penuh nyata (simulasi
  quota/write-failure saja). SAF move dari subfolder bergantung
  derivasi parent dari documentId; provider opaque bisa menjawab
  unsupported.
- Roadmap terbuka yang masuk akal (butuh keputusan pemilik): tes
  device menyeluruh + pengukuran low-end, thumbnail generator ringan
  bila terbukti perlu, WorkManager bila AndroidX diterima, klien sync
  desktop sesuai `docs/SYNC-PROTOCOL.md`, AAB/Play Store.

---

## 16. Dokumen pendamping

Di `docs/` (baca sebelum mengubah area terkait; sebagian dokumen fase
mencerminkan keadaan saat fase itu, kode adalah kebenaran terakhir):

| Dokumen | Isi |
|---|---|
| `ARCHITECTURE.md` | Keputusan stack, JNI, SAF fd bridge, opaque ID, transfer, service manager, website/media/cloud, model keamanan, performa |
| `API.md` | Kontrak API v1 penuh + contoh curl + legacy Phase 1 |
| `USER-GUIDE.md` | Panduan pengguna Bahasa Indonesia non-developer |
| `BACKGROUND.md` + `ALWAYS-ON-ACCEPTANCE.md` | Always-on, notifikasi, boot, baterai, checklist device |
| `PERFORMANCE.md` + `DEPENDENCY-AUDIT.md` | Pengukuran VM, matriks buffer, target vs aktual, prosedur ukur device |
| `SYNC-PROTOCOL.md` | Protokol sync + kontrak klien masa depan |
| `RELEASE-REPORT.md` | Laporan rc.1: APK universal, signing, keamanan, acceptance, checklist device |
| `PHASE2/3/4/5-ACCEPTANCE.md` | Kriteria penerimaan per fase |

Di luar repo, deliverable pemilik (APK tiap versi, preview redesign,
catatan redesign) disimpan terpisah dan tidak ditimpa antar-versi.

---

*NODEVA — your old phone, your own infrastructure. Local-first,
ringan, jujur soal batasnya.*
