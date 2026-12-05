package org.konnext.Konnext

import android.content.Context
import android.net.Uri
import androidx.documentfile.provider.DocumentFile
import java.io.File
import java.io.FileOutputStream
import java.nio.file.Files

object KonnextSafDocumentBridge {
    private const val PART_SUFFIX = ".konnext.part"

    fun validateRelativePath(relativePath: String): List<String>? {
        if (relativePath.isEmpty() || relativePath.contains('\u0000')) return null
        if (relativePath.startsWith('/') || relativePath.startsWith('\\')) return null
        val segments = relativePath.split('/', '\\').filter { it.isNotEmpty() && it != "." }
        if (segments.isEmpty() || segments.any { it == ".." || it.contains(':') }) return null
        return segments
    }

    fun resolveSafeTarget(rootDir: File, relativeName: String): Pair<File, File>? {
        val segments = validateRelativePath(relativeName) ?: return null
        if (!rootDir.exists() && !rootDir.mkdirs()) return null
        if (Files.isSymbolicLink(rootDir.toPath())) return null
        val canonicalRoot = rootDir.canonicalFile
        val canonicalRootPath = canonicalRoot.toPath()

        var cursor = canonicalRoot
        for (segment in segments) {
            cursor = File(cursor, segment)
            if (Files.isSymbolicLink(cursor.toPath())) return null
        }

        val partFile = File("${cursor.path}$PART_SUFFIX")
        if (Files.isSymbolicLink(partFile.toPath())) return null

        val parentDir = cursor.parentFile ?: return null
        if (!parentDir.exists() && !parentDir.mkdirs()) return null
        val canonicalParent = parentDir.canonicalFile
        if (!canonicalParent.toPath().startsWith(canonicalRootPath)) return null

        val finalTarget = File(canonicalParent, cursor.name)
        val finalPart = File("${finalTarget.path}$PART_SUFFIX")
        if (Files.isSymbolicLink(finalTarget.toPath()) || Files.isSymbolicLink(finalPart.toPath())) {
            return null
        }
        return finalTarget to finalPart
    }

    fun stageUriToCache(
        context: Context,
        sourceUri: Uri,
        relativeName: String,
    ): File? {
        val root = File(context.cacheDir, "konnext_saf_stage")
        val (target, partFile) = resolveSafeTarget(root, relativeName) ?: return null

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
