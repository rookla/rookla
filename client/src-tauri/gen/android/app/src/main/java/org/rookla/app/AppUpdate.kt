package org.rookla.app

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import android.widget.ProgressBar
import androidx.core.content.FileProvider
import org.json.JSONObject
import java.io.File
import java.lang.ref.WeakReference
import java.net.HttpURLConnection
import java.net.URL
import java.util.Locale

/**
 * Updates for the APK outside an app store.
 *
 * Release builds signed with the release key (BuildConfig.UPDATE_CHECK) ask
 * GitHub for the latest release when the app comes to the foreground, at
 * most every few hours. If it is newer than the installed version, a native
 * dialog offers it; on "Install" the APK is downloaded into the cache and
 * handed to Android's package installer, which asks the user once more and
 * only accepts an APK signed with the same key as the installed app. All of
 * this runs natively: the web view has no part in it.
 */
object AppUpdate {
  private const val TAG = "RooklaUpdate"
  private const val INTERVAL_MS = 6 * 60 * 60 * 1000L
  private const val RETRY_MS = 30 * 60 * 1000L
  private const val APK_SUFFIX = "_android.apk"
  private const val APK_TYPE = "application/vnd.android.package-archive"

  private val main = Handler(Looper.getMainLooper())
  private var activity = WeakReference<Activity>(null)
  private var nextCheck = 0L
  private var checking = false
  private var busy = false
  /** A version the user postponed: not offered again until the app restarts. */
  private var postponed: String? = null
  /** A downloaded APK waiting for the "install unknown apps" permission. */
  private var pending: File? = null
  private var cleaned = false

  private class Release(val version: String, val url: String, val size: Long)

  /** Call from the activity's onResume. */
  fun onResume(activity: Activity) {
    if (!BuildConfig.UPDATE_CHECK) return
    this.activity = WeakReference(activity)
    if (!cleaned) {
      cleaned = true
      // An APK left from the update that started this version.
      updateDir(activity).deleteRecursively()
    }
    pending?.let { apk ->
      // Back from the settings: without the permission the update is offered
      // again later.
      pending = null
      if (canInstall(activity)) install(activity, apk)
      return
    }
    val now = System.currentTimeMillis()
    if (checking || busy || now < nextCheck) return
    checking = true
    val current = installedVersion(activity)
    Thread {
      val release =
        try {
          latest().also { nextCheck = System.currentTimeMillis() + INTERVAL_MS }
        } catch (e: Exception) {
          Log.w(TAG, "update check failed", e)
          nextCheck = System.currentTimeMillis() + RETRY_MS
          null
        }
      main.post {
        checking = false
        if (release != null && release.version != postponed && isNewer(release.version, current)) {
          offer(release, current)
        }
      }
    }.start()
  }

  private fun installedVersion(activity: Activity): String =
    try {
      activity.packageManager.getPackageInfo(activity.packageName, 0).versionName ?: ""
    } catch (e: Exception) {
      ""
    }

  /** The latest release and its APK, or null if it has none. */
  private fun latest(): Release? {
    val conn = URL(BuildConfig.UPDATE_URL).openConnection() as HttpURLConnection
    conn.connectTimeout = 15_000
    conn.readTimeout = 15_000
    conn.setRequestProperty("Accept", "application/vnd.github+json")
    conn.setRequestProperty("User-Agent", "Rookla-Android")
    try {
      if (conn.responseCode != 200) throw IllegalStateException("HTTP ${conn.responseCode}")
      val json = JSONObject(conn.inputStream.bufferedReader().use { it.readText() })
      val version = json.getString("tag_name").removePrefix("v")
      val assets = json.getJSONArray("assets")
      for (i in 0 until assets.length()) {
        val asset = assets.getJSONObject(i)
        val url = asset.getString("browser_download_url")
        // Plain http only in debug builds, for local tests.
        if (asset.getString("name").endsWith(APK_SUFFIX) && (url.startsWith("https://") || BuildConfig.DEBUG)) {
          return Release(version, url, asset.optLong("size", -1))
        }
      }
      return null
    } finally {
      conn.disconnect()
    }
  }

  /** Whether dotted version [a] is newer than [b]; pre-release tags never are. */
  fun isNewer(a: String, b: String): Boolean {
    if (a.contains('-')) return false
    val x = a.split('.').map { it.toIntOrNull() ?: return false }
    val y = b.substringBefore('-').split('.').map { it.toIntOrNull() ?: 0 }
    for (i in 0 until maxOf(x.size, y.size)) {
      val d = x.getOrElse(i) { 0 } - y.getOrElse(i) { 0 }
      if (d != 0) return d > 0
    }
    return false
  }

  private fun alive(): Activity? = activity.get()?.takeUnless { it.isFinishing || it.isDestroyed }

  private fun offer(release: Release, current: String) {
    val activity = alive() ?: return
    val t = texts()
    AlertDialog.Builder(activity)
      .setTitle(t.title)
      .setMessage(t.available.replace("{version}", release.version).replace("{current}", current))
      .setPositiveButton(t.install) { _, _ -> download(release) }
      .setNegativeButton(t.later) { _, _ -> postponed = release.version }
      .setOnCancelListener { postponed = release.version }
      .show()
  }

  private fun updateDir(activity: Activity) = File(activity.cacheDir, "updates")

  private fun download(release: Release) {
    val activity = alive() ?: return
    val t = texts()
    busy = true
    val bar = ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal).apply {
      max = 100
      isIndeterminate = release.size <= 0
      val pad = (24 * activity.resources.displayMetrics.density).toInt()
      setPadding(pad, pad / 2, pad, 0)
    }
    val dialog =
      AlertDialog.Builder(activity).setTitle(t.title).setMessage(t.downloading).setView(bar).setCancelable(false).show()
    val dir = updateDir(activity)
    Thread {
      val result =
        runCatching {
          dir.deleteRecursively()
          dir.mkdirs()
          val file = File(dir, "Rookla_${release.version}.apk")
          val conn = URL(release.url).openConnection() as HttpURLConnection
          conn.connectTimeout = 15_000
          conn.readTimeout = 30_000
          conn.setRequestProperty("User-Agent", "Rookla-Android")
          try {
            if (conn.responseCode != 200) throw IllegalStateException("HTTP ${conn.responseCode}")
            var done = 0L
            var shown = -1
            conn.inputStream.use { input ->
              file.outputStream().use { output ->
                val buf = ByteArray(64 * 1024)
                while (true) {
                  val n = input.read(buf)
                  if (n < 0) break
                  output.write(buf, 0, n)
                  done += n
                  if (release.size > 0) {
                    val pct = (done * 100 / release.size).toInt()
                    if (pct != shown) {
                      shown = pct
                      main.post { bar.progress = pct }
                    }
                  }
                }
              }
            }
            if (release.size > 0 && done != release.size) throw IllegalStateException("incomplete download")
          } finally {
            conn.disconnect()
          }
          file
        }
      main.post {
        busy = false
        runCatching { dialog.dismiss() }
        result
          .onSuccess { install(it) }
          .onFailure { e ->
            Log.w(TAG, "update download failed", e)
            dir.deleteRecursively()
            alive()?.let { a ->
              AlertDialog.Builder(a)
                .setTitle(t.title)
                .setMessage(t.failed.replace("{error}", e.message ?: e.javaClass.simpleName))
                .setPositiveButton(android.R.string.ok, null)
                .show()
            }
          }
      }
    }.start()
  }

  private fun canInstall(activity: Activity) =
    Build.VERSION.SDK_INT < Build.VERSION_CODES.O || activity.packageManager.canRequestPackageInstalls()

  private fun install(apk: File) {
    val activity = alive() ?: return
    if (canInstall(activity)) {
      install(activity, apk)
      return
    }
    // Android 8+: the user allows Rookla to install apps once; the install
    // continues when they come back (onResume).
    val t = texts()
    AlertDialog.Builder(activity)
      .setTitle(t.title)
      .setMessage(t.permission)
      .setPositiveButton(t.settings) { _, _ ->
        pending = apk
        runCatching {
          activity.startActivity(
            Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${activity.packageName}")),
          )
        }.onFailure { pending = null }
      }
      .setNegativeButton(t.later, null)
      .show()
  }

  private fun install(activity: Activity, apk: File) {
    val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", apk)
    val intent =
      Intent(Intent.ACTION_VIEW)
        .setDataAndType(uri, APK_TYPE)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    runCatching { activity.startActivity(intent) }.onFailure { Log.w(TAG, "could not start the installer", it) }
  }

  private class Texts(
    val title: String,
    val available: String,
    val install: String,
    val later: String,
    val downloading: String,
    val permission: String,
    val settings: String,
    val failed: String,
  )

  private fun texts(): Texts =
    if (Locale.getDefault().language == "de") {
      Texts(
        title = "Rookla-Update",
        available = "Rookla {version} ist verfügbar (installiert: {current}). Jetzt herunterladen und installieren?",
        install = "Installieren",
        later = "Später",
        downloading = "Update wird heruntergeladen …",
        permission =
          "Damit Rookla sich selbst aktualisieren kann, erlaube einmalig „Apps aus dieser Quelle installieren“. " +
            "Danach geht die Installation weiter.",
        settings = "Einstellungen öffnen",
        failed = "Das Update konnte nicht heruntergeladen werden: {error}",
      )
    } else {
      Texts(
        title = "Rookla update",
        available = "Rookla {version} is available (installed: {current}). Download and install it now?",
        install = "Install",
        later = "Later",
        downloading = "Downloading the update …",
        permission =
          "To update itself, Rookla needs permission to install apps once (\"Allow from this source\"). " +
            "The installation continues afterwards.",
        settings = "Open settings",
        failed = "The update could not be downloaded: {error}",
      )
    }
}
