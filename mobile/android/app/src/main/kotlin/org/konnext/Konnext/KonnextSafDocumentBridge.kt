package org.konnext.Konnext

import android.content.Context
import android.net.Uri
import androidx.documentfile.provider.DocumentFile
import java.io.File
import java.io.FileOutputStream

object KonnextSafDocumentBridge {
    private const val PART_SUFFIX = ".konnext.part"

    fun validateRelativePath(relativePath: String): List<String>? {
        if (relativePath.isEmpty() || relativePath.contains('\u0000')) return null
        if (relativePath.startsWith('/') || relativePath.startsWith('\\')) return null
        val segments = relativePath.split('/', '\\').filter { it.isNotEmpty() && it != "." }
        if (segments.isEmpty() || segments.any { it == ".." || it.contains(':') }) return null
        return segments
    }

    fun stageUriToCache(
        context: Context,
        sourceUri: Uri,
        relativeName: String,
    ): File? {
        val segments = validateRelativePath(relativeName) ?: return null
        val root = File(context.cacheDir, "konnext_saf_stage").apply { mkdirs() }
        val canonicalRoot = root.canonicalFile
        val target = File(canonicalRoot, segments.joinToString(File.separator))
        val partFile = File("${target.path}$PART_SUFFIX")
        partFile.parentFile?.mkdirs()

        val canonicalParent = partFile.parentFile?.canonicalFile ?: return null
        if (!canonicalParent.path.startsWith(canonicalRoot.path)) return null

        context.contentResolver.openInputStream(sourceUri)?.use { input ->
            FileOutputStream(partFile).use { output ->
                input.copyTo(output, bufferSize = 64 * 1024)
            }
        } ?: return null

        if (!partFile.renameTo(target)) {
            partFile.delete()
            return null
        }
        return target
    }

    fun listTreeFiles(context: Context, treeUri: Uri): List<Pair<String, Long>> {
        val root = DocumentFile.fromTreeUri(context, treeUri) ?: return emptyList()
        return root.listFiles()
            .filter { it.isFile && !it.name.isNullOrBlank() }
            .map { (it.name ?: "unnamed") to it.length() }
    }
}
