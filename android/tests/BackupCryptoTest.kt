package com.nodeva.app

/**
 * VM unit tests for BackupCrypto. Pure JVM, no Android runtime, no
 * test framework: compile with kotlinc together with BackupCrypto.kt
 * and run main. Example:
 *   kotlinc -include-runtime -d /tmp/backup-test.jar \
 *     android/app/src/main/java/com/nodeva/app/BackupCrypto.kt \
 *     android/tests/BackupCryptoTest.kt
 *   java -jar /tmp/backup-test.jar
 */
private var passed = 0
private var failed = 0

private fun check(name: String, cond: Boolean) {
    if (cond) { passed++; println("PASS $name") }
    else { failed++; println("FAIL $name") }
}

private fun checkThrows(name: String, block: () -> Unit) {
    try {
        block()
        check(name, false)
    } catch (e: BackupCrypto.BackupCryptoException) {
        check(name, true)
    }
}

fun main() {
    val plain = """{"format":"nodeva-backup","version":1,"port":8787,""" +
        """"note":"halo dunia — ünïcode ✓"}"""
    val password = "kata-sandi-backup-123".toCharArray()

    // Roundtrip + envelope marking.
    val envelope = BackupCrypto.encrypt(plain, password)
    check("envelope is marked encrypted", BackupCrypto.isEncrypted(envelope))
    check("plain json is not marked encrypted", !BackupCrypto.isEncrypted(plain))
    check("roundtrip restores plaintext",
        BackupCrypto.decrypt(envelope, password) == plain)
    check("plaintext not visible in envelope",
        !envelope.contains("halo dunia") && !envelope.contains("8787"))

    // Fresh salt/IV: same input encrypts differently every time.
    val envelope2 = BackupCrypto.encrypt(plain, password)
    check("salt/iv random per file", envelope != envelope2)
    check("second envelope also roundtrips",
        BackupCrypto.decrypt(envelope2, password) == plain)

    // Wrong password fails (GCM tag), never returns partial data.
    checkThrows("wrong password fails") {
        BackupCrypto.decrypt(envelope, "salah-password".toCharArray())
    }
    checkThrows("empty-ish wrong password fails") {
        BackupCrypto.decrypt(envelope, "x".toCharArray())
    }

    // Tampering: flip one ciphertext character, and one salt char.
    val ctStart = envelope.indexOf("\"ciphertext\": \"") + 15
    val flipped = envelope.substring(0, ctStart) +
        (if (envelope[ctStart] == 'A') 'B' else 'A') +
        envelope.substring(ctStart + 1)
    checkThrows("tampered ciphertext fails") {
        BackupCrypto.decrypt(flipped, password)
    }
    val saltStart = envelope.indexOf("\"salt\": \"") + 9
    val saltFlipped = envelope.substring(0, saltStart) +
        (if (envelope[saltStart] == 'A') 'B' else 'A') +
        envelope.substring(saltStart + 1)
    checkThrows("tampered salt fails") {
        BackupCrypto.decrypt(saltFlipped, password)
    }

    // Malformed / unsupported envelopes fail closed.
    checkThrows("plain json rejected as envelope") {
        BackupCrypto.decrypt(plain, password)
    }
    checkThrows("future version rejected") {
        BackupCrypto.decrypt(
            envelope.replace("\"version\": 1", "\"version\": 99"), password
        )
    }
    checkThrows("truncated envelope rejected") {
        BackupCrypto.decrypt(envelope.take(envelope.length / 2), password)
    }
    checkThrows("absurd iteration count rejected") {
        BackupCrypto.decrypt(
            envelope.replace(
                "\"iterations\": ${BackupCrypto.ITERATIONS}",
                "\"iterations\": 99999999"
            ), password
        )
    }

    // PBKDF2-HMAC-SHA256 known vector (RFC 7914 §11, first 32 bytes
    // of the dkLen=64 vector for P="password", S="salt", c=1).
    val derived = BackupCrypto.deriveKey("password".toCharArray(),
        "salt".toByteArray(Charsets.UTF_8), 1)
    val hex = derived.joinToString("") { "%02x".format(it) }
    check("PBKDF2-HMAC-SHA256 RFC7914 vector",
        hex == "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b")

    // Base64 codec edges (padding lengths 0/1/2, binary bytes).
    for (size in listOf(0, 1, 2, 3, 4, 5, 31, 32, 33, 255)) {
        val data = ByteArray(size) { (it * 37 + 11).toByte() }
        val back = BackupCrypto.base64Decode(BackupCrypto.base64Encode(data))
        check("base64 roundtrip size=$size", back.contentEquals(data))
    }
    check("base64 known value",
        BackupCrypto.base64Encode("NODEVA".toByteArray()) == "Tk9ERVZB")

    println("BackupCryptoTest: $passed passed, $failed failed")
    if (failed > 0) kotlin.system.exitProcess(1)
}
