package com.nodeva.app

import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * Password encryption for NODEVA backup files (Phase 6).
 *
 * Pure JVM: no Android types, no org.json, no java.util.Base64
 * (API 26+ on Android) and no SecretKeyFactory PBKDF2WithHmacSHA256
 * (also API 26+ on Android). PBKDF2-HMAC-SHA256 is implemented here
 * on top of Mac/HmacSHA256, which exists on every supported Android
 * version (minSdk 23) and on the desktop JVM, so the exact same code
 * is unit-tested in android/tests/BackupCryptoTest.kt.
 *
 * File format (a JSON document, clearly marked):
 * {
 *   "format": "nodeva-backup-encrypted",
 *   "version": 1,
 *   "kdf": "PBKDF2-HMAC-SHA256",
 *   "iterations": 210000,
 *   "cipher": "AES-256-GCM",
 *   "salt": "<base64, 16 random bytes>",
 *   "iv": "<base64, 12 random bytes>",
 *   "ciphertext": "<base64, AES-GCM ciphertext + 128-bit tag>"
 * }
 * The plaintext inside is the backup JSON. Callers must strip
 * secrets (password hash, tokens) before encrypting: encryption is
 * protection for the file, not a licence to put secrets in it.
 * A wrong password and a tampered file both fail GCM tag
 * verification and raise [BackupCryptoException]; they are
 * indistinguishable by design.
 */
object BackupCrypto {

    const val FORMAT = "nodeva-backup-encrypted"
    const val VERSION = 1
    const val ITERATIONS = 210_000
    private const val SALT_BYTES = 16
    private const val IV_BYTES = 12
    private const val KEY_BYTES = 32
    private const val GCM_TAG_BITS = 128

    class BackupCryptoException(message: String) : Exception(message)

    fun isEncrypted(text: String): Boolean =
        stringField(text, "format") == FORMAT

    /** Encrypt [plainJson] under [password]; returns the marked
     *  JSON envelope above. Salt and IV are fresh random per call. */
    fun encrypt(plainJson: String, password: CharArray): String {
        require(password.isNotEmpty()) { "backup password must not be empty" }
        val random = SecureRandom()
        val salt = ByteArray(SALT_BYTES).also { random.nextBytes(it) }
        val iv = ByteArray(IV_BYTES).also { random.nextBytes(it) }
        val key = deriveKey(password, salt, ITERATIONS)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(
            Cipher.ENCRYPT_MODE,
            SecretKeySpec(key, "AES"),
            GCMParameterSpec(GCM_TAG_BITS, iv)
        )
        val ct = cipher.doFinal(plainJson.toByteArray(Charsets.UTF_8))
        return "{\n" +
            "  \"format\": \"$FORMAT\",\n" +
            "  \"version\": $VERSION,\n" +
            "  \"kdf\": \"PBKDF2-HMAC-SHA256\",\n" +
            "  \"iterations\": $ITERATIONS,\n" +
            "  \"cipher\": \"AES-256-GCM\",\n" +
            "  \"salt\": \"${base64Encode(salt)}\",\n" +
            "  \"iv\": \"${base64Encode(iv)}\",\n" +
            "  \"ciphertext\": \"${base64Encode(ct)}\"\n" +
            "}\n"
    }

    /** Decrypt an envelope produced by [encrypt]. Throws
     *  [BackupCryptoException] on wrong password, tampering, or a
     *  malformed/unsupported envelope — never returns partial data. */
    fun decrypt(envelopeJson: String, password: CharArray): String {
        if (!isEncrypted(envelopeJson)) {
            throw BackupCryptoException("not a $FORMAT file")
        }
        val version = intField(envelopeJson, "version")
            ?: throw BackupCryptoException("missing version")
        if (version != VERSION) {
            throw BackupCryptoException("unsupported backup version $version")
        }
        if (stringField(envelopeJson, "kdf") != "PBKDF2-HMAC-SHA256" ||
            stringField(envelopeJson, "cipher") != "AES-256-GCM"
        ) {
            throw BackupCryptoException("unsupported kdf/cipher in backup file")
        }
        val iterations = intField(envelopeJson, "iterations")
            ?: throw BackupCryptoException("missing iterations")
        if (iterations < 10_000 || iterations > 2_000_000) {
            throw BackupCryptoException("unreasonable iteration count $iterations")
        }
        val salt = decodeField(envelopeJson, "salt")
        val iv = decodeField(envelopeJson, "iv")
        val ct = decodeField(envelopeJson, "ciphertext")
        if (salt.size < 8 || iv.size != IV_BYTES || ct.isEmpty()) {
            throw BackupCryptoException("malformed salt/iv/ciphertext")
        }
        val key = deriveKey(password, salt, iterations)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(
            Cipher.DECRYPT_MODE,
            SecretKeySpec(key, "AES"),
            GCMParameterSpec(GCM_TAG_BITS, iv)
        )
        val plain = try {
            cipher.doFinal(ct)
        } catch (e: Exception) {
            throw BackupCryptoException(
                "wrong password or corrupted backup file"
            )
        }
        return String(plain, Charsets.UTF_8)
    }

    /** PBKDF2 (RFC 2898) with HMAC-SHA256, 32-byte output. */
    internal fun deriveKey(
        password: CharArray, salt: ByteArray, iterations: Int
    ): ByteArray {
        val passwordBytes = String(password).toByteArray(Charsets.UTF_8)
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(passwordBytes, "HmacSHA256"))
        val hLen = mac.macLength
        val blocks = (KEY_BYTES + hLen - 1) / hLen
        val out = ByteArray(blocks * hLen)
        for (block in 1..blocks) {
            mac.reset()
            mac.update(salt)
            mac.update(
                byteArrayOf(
                    (block ushr 24).toByte(), (block ushr 16).toByte(),
                    (block ushr 8).toByte(), block.toByte()
                )
            )
            var u = mac.doFinal()
            val t = u.copyOf()
            for (i in 1 until iterations) {
                mac.reset()
                u = mac.doFinal(u)
                for (j in t.indices) t[j] = (t[j].toInt() xor u[j].toInt()).toByte()
            }
            System.arraycopy(t, 0, out, (block - 1) * hLen, hLen)
        }
        return out.copyOf(KEY_BYTES)
    }

    // --- minimal field extraction for our own envelope ---
    // Values we read are base64 / fixed tokens / integers, so a
    // strict pattern is safer than pulling a JSON parser into this
    // pure-JVM file. Anything unexpected fails closed above.

    private fun stringField(json: String, key: String): String? {
        val m = Regex("\"$key\"\\s*:\\s*\"([^\"]*)\"").find(json) ?: return null
        return m.groupValues[1]
    }

    private fun intField(json: String, key: String): Int? {
        val m = Regex("\"$key\"\\s*:\\s*(\\d+)").find(json) ?: return null
        return m.groupValues[1].toIntOrNull()
    }

    private fun decodeField(json: String, key: String): ByteArray {
        val v = stringField(json, key)
            ?: throw BackupCryptoException("missing $key")
        return try {
            base64Decode(v)
        } catch (e: IllegalArgumentException) {
            throw BackupCryptoException("invalid base64 in $key")
        }
    }

    // --- RFC 4648 base64 (standard alphabet, with padding) ---
    // Implemented here because android.util.Base64 is Android-only
    // and java.util.Base64 needs API 26 on Android.

    private const val B64 =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

    internal fun base64Encode(data: ByteArray): String {
        val sb = StringBuilder((data.size + 2) / 3 * 4)
        var i = 0
        while (i + 3 <= data.size) {
            val n = ((data[i].toInt() and 0xFF) shl 16) or
                ((data[i + 1].toInt() and 0xFF) shl 8) or
                (data[i + 2].toInt() and 0xFF)
            sb.append(B64[(n ushr 18) and 63]).append(B64[(n ushr 12) and 63])
                .append(B64[(n ushr 6) and 63]).append(B64[n and 63])
            i += 3
        }
        when (data.size - i) {
            1 -> {
                val n = (data[i].toInt() and 0xFF) shl 16
                sb.append(B64[(n ushr 18) and 63]).append(B64[(n ushr 12) and 63])
                    .append("==")
            }
            2 -> {
                val n = ((data[i].toInt() and 0xFF) shl 16) or
                    ((data[i + 1].toInt() and 0xFF) shl 8)
                sb.append(B64[(n ushr 18) and 63]).append(B64[(n ushr 12) and 63])
                    .append(B64[(n ushr 6) and 63]).append('=')
            }
        }
        return sb.toString()
    }

    internal fun base64Decode(text: String): ByteArray {
        val clean = text.filter { !it.isWhitespace() }
        require(clean.length % 4 == 0) { "base64 length" }
        val rev = IntArray(128) { -1 }
        for ((idx, c) in B64.withIndex()) rev[c.code] = idx
        val out = ArrayList<Byte>(clean.length / 4 * 3)
        var i = 0
        while (i < clean.length) {
            val last = i + 4 == clean.length
            val pad = if (last) clean.substring(i).count { it == '=' } else 0
            require(pad <= 2) { "base64 padding" }
            var n = 0
            for (j in 0 until 4) {
                val c = clean[i + j]
                val v = when {
                    c == '=' -> 0
                    c.code < 128 && rev[c.code] >= 0 -> rev[c.code]
                    else -> throw IllegalArgumentException("base64 char '$c'")
                }
                n = (n shl 6) or v
            }
            out.add((n ushr 16).toByte())
            if (pad < 2) out.add((n ushr 8).toByte())
            if (pad < 1) out.add(n.toByte())
            i += 4
        }
        return ByteArray(out.size) { out[it] }
    }
}
