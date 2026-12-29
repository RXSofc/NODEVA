# Panduan Pengguna NODEVA

NODEVA mengubah HP Android lama kamu jadi server rumahan kecil:
file server, website statis, perpustakaan media, dan cloud pribadi,
semua jalan dari HP itu sendiri. Panduan ini buat pengguna, bukan
developer. Bahasa santai, tapi jujur soal batasnya.

> **Status: release candidate (1.0.0-rc.1).** Sudah diuji di
> beberapa HP, **belum teruji di semua HP**. Kalau ada yang aneh di
> HP kamu, itu informasi berharga, bukan kegagalan kamu.

## Satu APK untuk semua

NODEVA cuma punya **satu file APK universal**:
`nodeva-1.0.0-rc.1-universal.apk`. Di dalamnya sudah ada library
untuk semua arsitektur umum (arm64-v8a, armeabi-v7a, x86_64), jadi
kamu tidak perlu milih-milih versi. Satu file, install di HP mana
pun yang didukung.

**Versi Android yang didukung: Android 6.0 (Marshmallow) ke atas.**
Kenapa tidak lebih tua? Karena password admin disimpan terenkripsi
pakai Android Keystore AES-GCM, yang baru ada di Android 6.0.
Menurunkan lagi berarti melemahkan keamanan penyimpanan password,
dan itu tidak dilakukan.

Catatan jujur soal Android 6–7: aplikasi dan tampilannya sudah
disiapkan untuk Android 6.0+, tapi mesin server di dalamnya
(library native) harus di-link untuk API 23 supaya benar-benar
jalan di Android 6/7. Build release resmi memakai API 23; kalau
suatu build dibuat dengan pengaturan native API 26, build itu
efektifnya hanya jalan di Android 8.0+ walaupun bisa ter-install
di Android 6/7. Di Android 6/7 juga ada dua hal kecil yang tidak
tersedia: *move/copy* file di folder pilihan (SAF) butuh Android
7.0+ — di Android 6.0 pakai download lalu upload — dan pembacaan
suhu perangkat butuh Android 10+, di bawah itu tampilannya
menulis "n/a", bukan angka karangan.

## Instalasi

1. Download file APK universal-nya ke HP.
2. Buka file-nya. Android akan minta izin "install aplikasi dari
   sumber ini" untuk aplikasi yang kamu pakai membuka file
   (browser/file manager). Izinkan untuk sumber itu saja.
3. **Play Protect** mungkin menampilkan peringatan karena NODEVA
   tidak berasal dari Play Store. Itu wajar untuk aplikasi
   sideload. Kalau kamu dapat APK-nya dari sumber yang kamu
   percaya, pilih "Install anyway" / "Tetap install". Kalau
   sumbernya tidak jelas, jangan install.
4. **Pernah install versi debug sebelumnya?** Uninstall dulu
   versi debug-nya, baru install versi release ini. Android
   menolak update kalau tanda tangan (signing) aplikasinya beda,
   dan versi debug vs release memang beda tanda tangan. Uninstall
   menghapus pengaturan dan folder sandbox NODEVA, jadi export
   backup dulu (Settings → Backup & restore) kalau mau menyimpan
   konfigurasi, dan salin file penting dari folder shared.
5. Buka NODEVA. Di Android 13+ kamu akan diminta izin notifikasi
   — izinkan supaya notifikasi server (yang ada tombol Stop-nya)
   bisa tampil. Di Android lebih tua izin ini otomatis.

## Setup awal

Pertama kali buka, NODEVA minta:

- **Username admin** (default `admin`, boleh diganti).
- **Password admin** minimal 8 karakter. Ini password untuk login
  dari browser perangkat lain. Simpan baik-baik; NODEVA tidak
  menyimpan password aslinya, hanya hash-nya, dan hash itu pun
  dienkripsi lagi pakai Android Keystore. Lupa password = reset
  dari aplikasi di HP-nya (Settings → Change password), tidak ada
  "lupa password" lewat email.

Secara default server **hanya bisa diakses dari HP itu sendiri**
(127.0.0.1). Akses dari perangkat lain (LAN) harus kamu nyalakan
sendiri di Settings. Itu disengaja.

## Start / stop / restart

- **Start**: tombol "Start server" di Overview. Notifikasi
  persisten muncul selama server jalan — itu tanda server hidup,
  lengkap dengan alamat akses, layanan aktif, dan uptime.
- **Stop**: tombol Stop di Overview atau di notifikasi. Server
  yang kamu stop sendiri tidak akan bangun sendiri.
- **Restart**: tombol Restart di Overview atau notifikasi.
  Perubahan pengaturan server (port, LAN, layanan, Lite Mode)
  berlaku setelah restart.

Menutup aplikasi, minimize, atau mengunci layar **tidak**
menghentikan server. Yang menghentikan cuma tombol Stop, atau
Android/manufacturer yang membunuh prosesnya (lihat bagian
background di bawah).

## Akses dari perangkat lain (LAN)

1. Settings → nyalakan **LAN access**. Baca peringatannya.
2. Start (atau restart) server.
3. Di laptop/HP lain yang satu Wi-Fi, buka alamat yang tampil di
   Overview/notifikasi, misalnya `http://192.168.1.20:8787/`.
4. Login pakai username + password admin.

Hal yang perlu diketahui:

- Alamat IP HP bisa berubah kalau Wi-Fi reconnect. Alamat yang
  tampil di aplikasi selalu yang terbaru. Mau stabil? Atur DHCP
  reservation di router untuk HP ini.
- Koneksi LAN ini **HTTP biasa, bukan HTTPS**. Artinya lalu
  lintas di jaringan lokalmu tidak terenkripsi. Login tetap wajib,
  tapi jangan pakai password yang sama dengan akun penting lain,
  dan hanya nyalakan LAN di jaringan yang kamu percaya. Kalau
  suatu saat engine menyediakan opsi HTTPS, itu sifatnya opt-in
  dan akan diumumkan terpisah — panduan ini tidak mengklaim HTTPS
  sudah ada.
- Website yang kamu tandai **public** bisa dibuka tanpa login.
  Sisanya selalu butuh login.

## Remote access: jangan expose ke internet

NODEVA dirancang untuk jaringan rumah. **Jangan port-forward**
NODEVA ke internet, jangan taruh di IP publik. Alasannya sederhana:
HTTP tanpa enkripsi + server rumahan bukan kombinasi yang aman
untuk internet terbuka, sekuat apa pun password-nya. Akses jarak
jauh tidak aktif secara default dan memang tidak disediakan
sebagai fitur; kalau kamu butuh akses dari luar rumah, cara yang
masuk akal adalah VPN ke jaringan rumahmu sendiri (mis. WireGuard
di router), bukan membuka port NODEVA.

## Background operation & battery optimization

Server jalan sebagai *foreground service* dengan notifikasi
persisten. Itu cara paling sah di Android supaya server tetap
hidup saat layar mati. Tapi jujur: sebagian manufacturer agresif
membunuh aplikasi background demi baterai, dan tidak ada aplikasi
yang bisa menjanjikan 24/7 di semua HP.

Kalau server sering mati saat layar off:

1. Settings (di NODEVA) → **Battery optimization settings**, atau
   manual: Pengaturan Android → Aplikasi → NODEVA → Baterai →
   **Tidak dibatasi / Unrestricted**. NODEVA tidak mengubah
   pengaturan ini untukmu; kamu yang memutuskan.
2. Panduan umum per merek (nama menunya bisa beda antar versi):
   - **Xiaomi / Redmi / POCO (MIUI/HyperOS)**: Pengaturan →
     Aplikasi → NODEVA → Penghemat baterai → "Tidak ada
     pembatasan", dan nyalakan "Autostart" kalau ada. Kunci
     aplikasi di Recents (tahan kartu aplikasi → ikon gembok)
     juga membantu di sebagian versi.
   - **Samsung (One UI)**: Pengaturan → Aplikasi → NODEVA →
     Baterai → "Tidak dibatasi". Matikan juga NODEVA dari daftar
     "Aplikasi tidur" di Perawatan perangkat → Baterai → Batas
     penggunaan latar belakang.
   - **Oppo / Realme (ColorOS)**: Pengaturan → Baterai →
     Pengaturan baterai aplikasi → NODEVA → izinkan aktivitas
     latar belakang / autostart.
   - **Vivo (Funtouch/OriginOS)**: Pengaturan → Baterai → Konsumsi
     daya latar belakang tinggi → izinkan NODEVA; nyalakan juga
     autostart di Pengaturan → Aplikasi.
   - **Huawei / Honor (EMUI/MagicOS)**: Pengaturan → Aplikasi →
     NODEVA → Baterai → kelola manual: nyalakan autostart,
     secondary launch, dan run in background.
   - **Infinix / Tecno / itel (XOS/HiOS)**: Pengaturan → Baterai →
     mode hemat daya aplikasi → NODEVA → jangan batasi; izinkan
     autostart di Phone Master kalau ada.
   - **Pixel / Android murni**: cukup set Baterai → "Tidak
     dibatasi" seperti langkah 1.
3. **Keep CPU awake** (Settings) hanya nyalakan kalau server
   benar-benar membeku saat layar mati di HP kamu. Itu wake lock,
   makan baterai lebih banyak, maksimal 24 jam per start.
4. **Start automatically after boot** (opt-in, default mati):
   setelah HP restart dan kamu unlock, server start sendiri.
   Kalau Android/manufacturer memblokir start dari background,
   kamu dapat notifikasi "tap to start" — ketuk, server jalan.

Tips HP tua: nyalakan **Lite Mode** di Settings. Konkurensi
transfer diturunkan, cache thumbnail diperkecil, sync ditunda,
log hanya peringatan. Tidak ada fitur yang hilang, cuma lebih
sabar. Berlaku setelah restart server.

## Keamanan: pengaturan yang penting

- **Password admin kuat & unik.** Ini kunci seluruh server.
- **LAN access** hanya di jaringan tepercaya; matikan kalau tidak
  dipakai.
- **Read-only mode** (Settings): blokir upload/rename/delete dari
  web/API dan Files. Cocok kalau server cuma buat berbagi file
  untuk dibaca.
- **Folder pilihan (SAF)**: NODEVA tidak punya izin storage umum.
  Folder di luar sandbox hanya bisa diakses kalau kamu sendiri
  yang memilihnya lewat picker sistem, dan izin itu bisa kamu
  cabut kapan pun. Folder bisa ditandai read-only per folder.
- **Website public** benar-benar public untuk siapa pun di
  jaringan yang bisa menjangkau server. Jangan taruh file pribadi
  di website public.
- **Izin aplikasi** cuma tujuh dan dijelaskan satu-satu di
  Settings → Permissions. Tidak ada izin lokasi, kontak, kamera,
  mikrofon, atau storage umum.
- Backup Android cloud/device **dimatikan** untuk NODEVA
  (`allowBackup=false`) supaya konfigurasi dan hash password tidak
  ikut ter-upload. Jalur resminya backup manual di bawah.

## Layanan (services)

Semua bisa dinyalakan/dimatikan di Settings → Services, dan
start/stop langsung dari layar Services:

- **File Server** — file lewat web/API: browse, upload, download,
  rename, hapus (kecuali read-only). Folder yang dibagikan diatur
  di tab Files: satu folder sandbox bawaan plus folder pilihanmu.
- **Websites** — website statis dari folder, di alamat
  `/sites/{slug}/`. Bisa login-only (default) atau public per
  situs.
- **Media** — perpustakaan media read-only dengan streaming
  (direct play) dan thumbnail opsional. Thumbnail mati secara
  default demi CPU/RAM HP tua; nyalakan di Settings kalau mau.
- **Personal Cloud** — sinkronisasi folder berpasangan (sync
  pairs) antar folder yang dibagikan, dengan aturan jaringan
  (mis. hanya Wi-Fi). Sync terjadwal jalan selama server hidup;
  server mati = sync tidak jalan, dan penghapusan tidak pernah
  dikonfirmasi otomatis.
- **Dashboard** — panel admin web (yang kamu buka dari browser).
- **REST API** — API JSON `/api/v1/*` buat script/aplikasi lain.

## Backup & restore

Di Settings → **Backup & restore**:

- **Export backup**: NODEVA mengambil konfigurasi dari engine
  (kalau server jalan) atau snapshot pengaturan Android (kalau
  server mati — sumbernya selalu ditulis jelas di dialog), lalu
  kamu pilih:
  - **Encrypt & save** (disarankan): file JSON terenkripsi
    AES-256-GCM dengan password backup pilihanmu (kunci diturunkan
    pakai PBKDF2-HMAC-SHA256, 210.000 iterasi, salt+IV acak).
    File-nya bertanda jelas `nodeva-backup-encrypted`. Lupa
    password backup = file tidak bisa dibuka, tidak ada jalan
    belakang.
  - **Save plain**: JSON terbaca biasa. Tetap tanpa password hash
    dan token, tapi siapa pun yang pegang file bisa membaca
    konfigurasi kamu.
  - File disimpan lewat picker sistem (SAF) ke lokasi pilihanmu.
- **Import / restore backup**: pilih file, masukkan password kalau
  terenkripsi, periksa ringkasannya, konfirmasi. Restore dikirim
  ke engine (`POST /api/v1/backup/import`), jadi **server harus
  sedang jalan**. Hasil atau error dari engine ditampilkan apa
  adanya; kalau gagal, konfigurasi lama tidak ditimpa diam-diam
  oleh aplikasi.
- **Password admin tidak pernah ada di backup**, terenkripsi atau
  tidak. Restore di HP baru: setup dulu (buat password admin di
  HP itu), start server, baru import. Restore tidak mengubah
  password admin yang berlaku di HP tujuan.

## Troubleshooting

**Perangkat lain tidak bisa membuka alamat server.**
Cek berurutan: server jalan? (notifikasi ada) → LAN access nyala
dan server sudah di-restart setelahnya? → kedua perangkat satu
Wi-Fi yang sama (bukan Wi-Fi tamu)? → alamat IP yang kamu ketik
sama dengan yang tampil di aplikasi sekarang? → sebagian router
punya "AP isolation / client isolation" yang memblokir antar
perangkat; matikan untuk jaringan ini. VPN aktif di salah satu
perangkat juga sering jadi biang.

**IP berubah-ubah.**
Normal kalau router memberi IP dinamis. Pakai alamat terbaru dari
aplikasi, atau atur DHCP reservation di router supaya IP HP ini
tetap.

**Notifikasi server hilang.**
Android 13+: cek izin notifikasi NODEVA di Pengaturan Android →
Aplikasi → NODEVA → Notifikasi. Sebagian manufacturer juga
menyembunyikan notifikasi foreground service. Notifikasi hilang
belum tentu server mati — cek status di aplikasi. Tapi tanpa
notifikasi, Android lebih gampang membunuh server; izinkan
notifikasinya.

**Server mati sendiri saat layar off.**
Itu battery optimization manufacturer. Ikuti bagian background di
atas untuk merek HP kamu. Cek juga Diagnostics → Error
diagnostics dan "Last background error" di Overview.

**Folder pilihan tiba-tiba tidak bisa diakses (SAF grant dicabut).**
Izin folder bisa hilang kalau folder dipindah/dihapus, kartu SD
dicabut, atau izin dicabut manual. NODEVA akan melaporkan error
izin, bukan diam-diam mengosongkan. Solusinya: tab Files → hapus
folder itu dari daftar → tambahkan lagi lewat picker. File di
foldernya sendiri tidak terhapus.

**Port bentrok / server gagal start.**
Port default 8787. Kalau aplikasi lain memakai port itu, ganti di
Settings → Port (1024–65535), restart server, dan pakai alamat
baru. Error start terakhir tampil di Overview dan Diagnostics.

**Lupa password admin.**
Buka NODEVA di HP-nya → Settings → Change password. Itu memang
sengaja hanya bisa dari HP fisiknya.

**Lupa password backup terenkripsi.**
Tidak bisa dipulihkan. Export ulang dengan password baru kalau
konfigurasi aslinya masih ada.

## FAQ

**HP saya Android berapa minimal?**
Android 6.0 ke atas, satu APK universal untuk semua arsitektur
umum. Lihat catatan Android 6–7 di bagian awal.

**Kenapa tidak di Play Store?**
Versi ini release candidate yang dibagikan sebagai APK langsung.
Play Protect yang cerewet itu konsekuensi sideload, bukan tanda
aplikasinya jahat — tapi tetap hanya install dari sumber tepercaya.

**Apakah file saya di-upload ke mana-mana?**
Tidak. Server jalan di HP kamu, file tetap di HP kamu. Tidak ada
akun cloud NODEVA. Yang bisa mengakses hanya perangkat di jaringan
lokalmu (kalau LAN nyala) setelah login, kecuali website yang
kamu tandai public.

**Boros baterai tidak?**
Server yang idle itu ringan; yang makan baterai adalah transfer
besar, thumbnail, sync, dan wake lock kalau kamu nyalakan. Di HP
tua pakai Lite Mode dan matikan thumbnail.

**Bisa jalan 24/7?**
Sering bisa, tidak pernah dijanjikan. Android dan manufacturer
punya kata akhir. Pengaturan baterai "Tidak dibatasi" + autostart
adalah kombinasi terbaik yang bisa kamu lakukan dari sisi pengguna.

**Data apa saja yang ada di file backup?**
Konfigurasi: port, LAN, layanan, daftar folder/website (nama dan
pengaturannya), batas transfer, cache, dan sejenisnya. Bukan file
kamu, bukan password, bukan token.

**Kenapa tampilannya bukan Compose / kenapa sederhana?**
Sengaja: UI native Kotlin Views tanpa AndroidX/Compose membuat
APK kecil dan ringan di HP tua, dan toolchain build-nya manual
tanpa Gradle. Identitas visualnya (graphite/off-white/steel/hijau
tua/amber, sudut tajam) dipertahankan persis; migrasi Compose
tidak memberi fungsi baru untuk pengguna.

---

*Panduan ini untuk NODEVA 1.0.0-rc.1. Kalau perilaku aplikasi di
HP kamu beda dari panduan ini, percaya HP kamu — lalu laporkan
bedanya, lengkap dengan merek HP dan versi Android-nya.*
