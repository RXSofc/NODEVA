package com.nodeva.app

import android.content.ContentResolver
import android.content.Context
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.provider.DocumentsContract
import org.json.JSONArray
import org.json.JSONObject
import java.io.FileNotFoundException

/**
 * Storage Access Framework bridge (Phase 2).
 *
 * Rust calls these @JvmStatic methods via JNI to reach folders the user
 * explicitly picked with ACTION_OPEN_DOCUMENT_TREE. NODEVA holds no
 * broad storage permission: access exists only while the persistable
 * URI grant for that tree is alive.
 *
 * Contract (fixed, shared with the Rust engine):
 *  - Every String result is JSON. Success: {"ok":true,...}.
 *    Failure: {"ok":false,"code":...,"message":...} where code is one of
 *    permission_revoked | not_found | unsupported | io_error.
 *  - Entry objects: {doc_id,name,mime,size,modified_unix,flags,is_dir}.
 *    size is -1 when the provider does not report one.
 *  - openRead/openWrite return a detached raw fd (>= 0) that Rust owns
 *    and must close, or -1 on any failure.
 *  - docId parameters may be "" to mean the tree root document.
 *
 * All methods may be called from Rust worker threads; ContentResolver
 * and DocumentsContract are thread-safe for this use.
 */
object SafBridge {

    @Volatile
    private var appContext: Context? = null

    /** Call from MainActivity.onCreate and ServerService before the
     *  engine starts, so Rust JNI callbacks always find a resolver. */
    @JvmStatic
    fun init(ctx: Context) {
        appContext = ctx.applicationContext
    }

    private fun resolver(): ContentResolver? = appContext?.contentResolver

    // ---------- JNI entry points (names/signatures are contractual) ----------

    @JvmStatic
    fun listChildren(treeUri: String, parentDocId: String): String = guard {
        val tree = Uri.parse(treeUri)
        val parentId = resolveDocId(tree, parentDocId)
        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentId)
        val entries = JSONArray()
        query(childrenUri)?.use { c ->
            while (c.moveToNext()) entries.put(entryJson(c))
        } ?: return@guard error("not_found", "Could not query children of $parentId")
        ok().put("entries", entries)
    }

    @JvmStatic
    fun stat(treeUri: String, docId: String): String = guard {
        val tree = Uri.parse(treeUri)
        val id = resolveDocId(tree, docId)
        val docUri = DocumentsContract.buildDocumentUriUsingTree(tree, id)
        query(docUri)?.use { c ->
            if (c.moveToFirst()) return@guard ok().put("entry", entryJson(c))
        }
        error("not_found", "Document not found: $id")
    }

    @JvmStatic
    fun openRead(treeUri: String, docId: String): Int =
        openFd(treeUri, docId, "r")

    @JvmStatic
    fun openWrite(treeUri: String, docId: String, truncate: Boolean): Int =
        openFd(treeUri, docId, if (truncate) "wt" else "w")

    @JvmStatic
    fun createDocument(treeUri: String, parentDocId: String, mime: String, name: String): String =
        guard {
            val res = resolver() ?: return@guard noContext()
            val tree = Uri.parse(treeUri)
            val parentId = resolveDocId(tree, parentDocId)
            val parentUri = DocumentsContract.buildDocumentUriUsingTree(tree, parentId)
            if (!supports(parentUri, DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE)) {
                return@guard error("unsupported", "Provider does not allow creating documents here")
            }
            val created = DocumentsContract.createDocument(res, parentUri, mime, name)
                ?: return@guard error("io_error", "Provider returned no document for '$name'")
            ok().put("doc_id", DocumentsContract.getDocumentId(created))
        }

    @JvmStatic
    fun deleteDocument(treeUri: String, docId: String): String = guard {
        val res = resolver() ?: return@guard noContext()
        val docUri = docUri(treeUri, docId)
        if (!supports(docUri, DocumentsContract.Document.FLAG_SUPPORTS_DELETE)) {
            return@guard error("unsupported", "Provider does not support delete for this document")
        }
        if (DocumentsContract.deleteDocument(res, docUri)) ok()
        else error("io_error", "Delete failed")
    }

    @JvmStatic
    fun renameDocument(treeUri: String, docId: String, name: String): String = guard {
        val res = resolver() ?: return@guard noContext()
        val docUri = docUri(treeUri, docId)
        if (!supports(docUri, DocumentsContract.Document.FLAG_SUPPORTS_RENAME)) {
            return@guard error("unsupported", "Provider does not support rename for this document")
        }
        val renamed = DocumentsContract.renameDocument(res, docUri, name)
            ?: return@guard error("io_error", "Rename failed")
        ok().put("doc_id", DocumentsContract.getDocumentId(renamed))
    }

    @JvmStatic
    fun moveDocument(
        treeUri: String, docId: String, fromParentDocId: String, toParentDocId: String
    ): String = guard {
        val res = resolver() ?: return@guard noContext()
        val tree = Uri.parse(treeUri)
        val docUri = DocumentsContract.buildDocumentUriUsingTree(tree, resolveDocId(tree, docId))
        if (!supports(docUri, DocumentsContract.Document.FLAG_SUPPORTS_MOVE)) {
            return@guard error("unsupported", "Provider does not support move for this document")
        }
        // Rust opaque ids carry only the documentId, so fromParentDocId may
        // be "". Derive the parent for path-like documentIds (the common
        // ExternalStorageProvider form "primary:Download/file.txt" ->
        // "primary:Download"); opaque providers fall back to the tree root
        // and may answer unsupported/io_error, which surfaces honestly.
        val effectiveFrom = when {
            fromParentDocId.isNotEmpty() -> fromParentDocId
            docId.contains('/') -> docId.substringBeforeLast('/')
            else -> ""
        }
        val fromUri = DocumentsContract.buildDocumentUriUsingTree(
            tree, resolveDocId(tree, effectiveFrom)
        )
        val toUri = DocumentsContract.buildDocumentUriUsingTree(
            tree, resolveDocId(tree, toParentDocId)
        )
        // DocumentsContract.moveDocument: API 24+. On API 23 the
        // honest answer is "unsupported", not a crash; copy+delete
        // via the web UI still works there.
        if (Build.VERSION.SDK_INT < 24) {
            return@guard error("unsupported",
                "Move needs Android 7.0+ (API 24); copy then delete instead")
        }
        val moved = DocumentsContract.moveDocument(res, docUri, fromUri, toUri)
            ?: return@guard error("io_error", "Move failed")
        ok().put("doc_id", DocumentsContract.getDocumentId(moved))
    }

    @JvmStatic
    fun copyDocument(treeUri: String, docId: String, toParentDocId: String): String = guard {
        val res = resolver() ?: return@guard noContext()
        val tree = Uri.parse(treeUri)
        val docUri = DocumentsContract.buildDocumentUriUsingTree(tree, resolveDocId(tree, docId))
        if (!supports(docUri, DocumentsContract.Document.FLAG_SUPPORTS_COPY)) {
            return@guard error("unsupported", "Provider does not support copy for this document")
        }
        val toUri = DocumentsContract.buildDocumentUriUsingTree(
            tree, resolveDocId(tree, toParentDocId)
        )
        // DocumentsContract.copyDocument: API 24+ (see move above).
        if (Build.VERSION.SDK_INT < 24) {
            return@guard error("unsupported",
                "Copy needs Android 7.0+ (API 24); download then upload instead")
        }
        val copied = DocumentsContract.copyDocument(res, docUri, toUri)
            ?: return@guard error("io_error", "Copy failed")
        ok().put("doc_id", DocumentsContract.getDocumentId(copied))
    }

    // ---------- internals ----------

    private val PROJECTION = arrayOf(
        DocumentsContract.Document.COLUMN_DOCUMENT_ID,
        DocumentsContract.Document.COLUMN_DISPLAY_NAME,
        DocumentsContract.Document.COLUMN_MIME_TYPE,
        DocumentsContract.Document.COLUMN_SIZE,
        DocumentsContract.Document.COLUMN_LAST_MODIFIED,
        DocumentsContract.Document.COLUMN_FLAGS
    )

    private fun resolveDocId(tree: Uri, docId: String): String =
        if (docId.isEmpty()) DocumentsContract.getTreeDocumentId(tree) else docId

    private fun docUri(treeUri: String, docId: String): Uri {
        val tree = Uri.parse(treeUri)
        return DocumentsContract.buildDocumentUriUsingTree(tree, resolveDocId(tree, docId))
    }

    private fun query(uri: Uri): Cursor? =
        resolver()?.query(uri, PROJECTION, null, null, null)

    private fun entryJson(c: Cursor): JSONObject {
        fun str(col: String): String {
            val i = c.getColumnIndex(col)
            return if (i >= 0 && !c.isNull(i)) c.getString(i) ?: "" else ""
        }
        fun lng(col: String, fallback: Long): Long {
            val i = c.getColumnIndex(col)
            return if (i >= 0 && !c.isNull(i)) c.getLong(i) else fallback
        }
        val mime = str(DocumentsContract.Document.COLUMN_MIME_TYPE)
        return JSONObject().apply {
            put("doc_id", str(DocumentsContract.Document.COLUMN_DOCUMENT_ID))
            put("name", str(DocumentsContract.Document.COLUMN_DISPLAY_NAME))
            put("mime", mime)
            put("size", lng(DocumentsContract.Document.COLUMN_SIZE, -1L))
            put(
                "modified_unix",
                lng(DocumentsContract.Document.COLUMN_LAST_MODIFIED, 0L) / 1000L
            )
            put("flags", lng(DocumentsContract.Document.COLUMN_FLAGS, 0L).toInt())
            put("is_dir", mime == DocumentsContract.Document.MIME_TYPE_DIR)
        }
    }

    /** True only when the provider advertises [flag] for this document.
     *  A missing flags column reads as unsupported: guessing would let
     *  Rust report success paths the provider never promised. */
    private fun supports(docUri: Uri, flag: Int): Boolean {
        val c = query(docUri) ?: return false
        c.use {
            if (!it.moveToFirst()) return false
            val i = it.getColumnIndex(DocumentsContract.Document.COLUMN_FLAGS)
            if (i < 0 || it.isNull(i)) return false
            return (it.getInt(i) and flag) != 0
        }
    }

    private fun openFd(treeUri: String, docId: String, mode: String): Int {
        return try {
            val res = resolver() ?: return -1
            // detachFd transfers ownership to the caller (Rust), which
            // closes the raw fd. Do not wrap it in a ParcelFileDescriptor
            // that could be garbage-collected closed underneath Rust.
            res.openFileDescriptor(docUri(treeUri, docId), mode)?.detachFd() ?: -1
        } catch (e: SecurityException) {
            -1 // grant revoked
        } catch (e: FileNotFoundException) {
            -1
        } catch (e: Exception) {
            -1
        }
    }

    private fun ok(): JSONObject = JSONObject().put("ok", true)

    private fun error(code: String, message: String): JSONObject = JSONObject()
        .put("ok", false)
        .put("code", code)
        .put("message", message)

    private fun noContext(): JSONObject =
        error("io_error", "SafBridge.init() has not been called yet")

    /** Runs [block], mapping provider exceptions onto contract codes. */
    private inline fun guard(block: () -> JSONObject): String {
        if (resolver() == null) return noContext().toString()
        return try {
            block().toString()
        } catch (e: SecurityException) {
            error("permission_revoked", e.message ?: "URI permission revoked").toString()
        } catch (e: FileNotFoundException) {
            error("not_found", e.message ?: "Document not found").toString()
        } catch (e: UnsupportedOperationException) {
            error("unsupported", e.message ?: "Operation not supported by provider").toString()
        } catch (e: IllegalArgumentException) {
            // Providers throw this for unknown/stale document ids.
            error("not_found", e.message ?: "Unknown document").toString()
        } catch (e: Exception) {
            error("io_error", e.message ?: e.javaClass.simpleName).toString()
        }
    }
}
