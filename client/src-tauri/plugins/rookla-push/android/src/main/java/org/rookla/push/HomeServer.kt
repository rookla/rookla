package org.rookla.push

import android.content.Context
import android.util.Log
import java.net.HttpURLConnection
import java.net.URL
import org.json.JSONObject

/** Tells the home server about a new endpoint while the app is closed. */
object HomeServer {
  private const val TIMEOUT_MS = 15_000

  /**
   * Moves the registration [old] to [new] (`PUT /push-devices/endpoint`, no
   * login needed). Blocks, so not on the main thread. If it fails, the app
   * registers again when it is opened.
   */
  fun move(context: Context, old: Registration, new: Registration) {
    val api = Store.apiUrl(context) ?: return
    try {
      val connection = URL("$api/push-devices/endpoint").openConnection() as HttpURLConnection
      try {
        connection.requestMethod = "PUT"
        connection.connectTimeout = TIMEOUT_MS
        connection.readTimeout = TIMEOUT_MS
        connection.instanceFollowRedirects = false
        connection.doOutput = true
        connection.setRequestProperty("Content-Type", "application/json")
        val registration =
          JSONObject()
            .put("kind", new.kind)
            .put("endpoint", new.endpoint)
            .put("p256dh", new.p256dh)
            .put("auth", new.auth)
        val body = JSONObject().put("endpoint", old.endpoint).put("auth", old.auth).put("new", registration)
        connection.outputStream.use { it.write(body.toString().toByteArray()) }
        val status = connection.responseCode
        if (status != 204) Log.w("RooklaPush", "moving the push registration: HTTP $status")
      } finally {
        connection.disconnect()
      }
    } catch (e: Exception) {
      Log.w("RooklaPush", "could not reach the home server about a new push endpoint")
    }
  }
}
