package org.rookla.push

import android.content.Context
import android.content.SharedPreferences
import org.json.JSONArray
import org.json.JSONObject

/** The device's push registration as the home server must know it. */
data class Registration(
  /** `fcm` or `unifiedpush`, as in the server API. */
  val kind: String,
  /** FCM registration token or UnifiedPush endpoint URL. */
  val endpoint: String,
  /** Uncompressed P-256 public key, base64url. */
  val p256dh: String,
  /** 16-byte authentication secret, base64url. */
  val auth: String,
  /** UnifiedPush distributor package, if any. */
  val distributor: String?,
) {
  fun toJson(): JSONObject =
    JSONObject()
      .put("kind", kind)
      .put("endpoint", endpoint)
      .put("p256dh", p256dh)
      .put("auth", auth)
      .put("distributor", distributor ?: JSONObject.NULL)
}

/**
 * Small persistent state in the app's private storage: the current
 * registration, the notification texts in the user's app language and the
 * recent lines of each shown notification.
 */
object Store {
  private const val PREFS = "rookla_push"
  private const val REGISTRATION = "registration"
  private const val LABELS = "labels"
  private const val API_URL = "api_url"
  private const val HISTORY = "history_"
  private const val MAX_LINES = 6

  private fun prefs(context: Context): SharedPreferences =
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

  fun registration(context: Context): Registration? {
    val raw = prefs(context).getString(REGISTRATION, null) ?: return null
    return try {
      val o = JSONObject(raw)
      Registration(
        o.getString("kind"),
        o.getString("endpoint"),
        o.getString("p256dh"),
        o.getString("auth"),
        if (o.isNull("distributor")) null else o.getString("distributor"),
      )
    } catch (e: Exception) {
      null
    }
  }

  fun saveRegistration(context: Context, registration: Registration?) {
    prefs(context).edit().apply {
      if (registration == null) remove(REGISTRATION) else putString(REGISTRATION, registration.toJson().toString())
    }.apply()
  }

  /** The API of the home server that knows the registration. */
  fun apiUrl(context: Context): String? = prefs(context).getString(API_URL, null)

  fun saveApiUrl(context: Context, url: String?) {
    prefs(context).edit().apply { if (url == null) remove(API_URL) else putString(API_URL, url) }.apply()
  }

  /** Text for `key`, from the labels the web client sent, else [fallback]. */
  fun label(context: Context, key: String, fallback: String): String {
    val raw = prefs(context).getString(LABELS, null) ?: return fallback
    return try {
      JSONObject(raw).optString(key, fallback).ifEmpty { fallback }
    } catch (e: Exception) {
      fallback
    }
  }

  fun saveLabels(context: Context, labels: JSONObject) {
    prefs(context).edit().putString(LABELS, labels.toString()).apply()
  }

  /** Appends a line (author, text, time) to a notification's history; returns all kept lines. */
  fun addLine(context: Context, id: Int, author: String, text: String, time: Long): List<Triple<String, String, Long>> {
    val lines = lines(context, id).toMutableList()
    lines.add(Triple(author, text, time))
    val kept = lines.takeLast(MAX_LINES)
    val array = JSONArray()
    for ((a, t, at) in kept) array.put(JSONObject().put("a", a).put("t", t).put("at", at))
    prefs(context).edit().putString(HISTORY + id, array.toString()).apply()
    return kept
  }

  fun lines(context: Context, id: Int): List<Triple<String, String, Long>> {
    val raw = prefs(context).getString(HISTORY + id, null) ?: return emptyList()
    return try {
      val array = JSONArray(raw)
      (0 until array.length()).map {
        val o = array.getJSONObject(it)
        Triple(o.getString("a"), o.getString("t"), o.getLong("at"))
      }
    } catch (e: Exception) {
      emptyList()
    }
  }

  fun clearAllLines(context: Context) {
    val prefs = prefs(context)
    prefs.edit().apply { prefs.all.keys.filter { it.startsWith(HISTORY) }.forEach { remove(it) } }.apply()
  }

  fun clearLines(context: Context, id: Int) {
    prefs(context).edit().remove(HISTORY + id).apply()
  }
}
