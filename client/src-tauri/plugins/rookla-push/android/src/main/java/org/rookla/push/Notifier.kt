package org.rookla.push

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.os.Build
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.Person
import org.json.JSONObject

/**
 * Shows decrypted pushes (`PushNotification` in the server's push API) as
 * Android notifications, one per channel, without starting the web view.
 */
object Notifier {
  private const val TAG = "RooklaPush"
  const val CHANNEL_MESSAGES = "messages"
  const val CHANNEL_CALLS = "calls"

  const val EXTRA_SERVER = "org.rookla.push.SERVER"
  const val EXTRA_CHANNEL = "org.rookla.push.CHANNEL"
  const val EXTRA_GUILD = "org.rookla.push.GUILD"
  const val EXTRA_ID = "org.rookla.push.ID"

  /** How long a call keeps ringing without an answer. */
  private const val CALL_TIMEOUT_MS = 45_000L

  /** Notification id of a channel (the same for every message in it). */
  fun idOf(server: String, channelId: String): Int = "$server|$channelId".hashCode()

  /** A ringing call has its own, so that a message doesn't replace it. */
  private fun callIdOf(server: String, channelId: String): Int = "$server|$channelId|call".hashCode()

  /** Shows one decrypted push; malformed ones are dropped. */
  fun show(context: Context, plaintext: ByteArray) {
    val n =
      try {
        JSONObject(String(plaintext, Charsets.UTF_8))
      } catch (e: Exception) {
        Log.w(TAG, "push is not JSON")
        return
      }
    val event = n.optString("event")
    val server = n.optString("server")
    val channelId = n.optString("channel_id")
    if (server.isEmpty() || channelId.isEmpty()) return
    val guildId = n.optString("guild_id").ifEmpty { null }
    val author = n.optJSONObject("author")?.optString("display_name").orEmpty().ifEmpty { "?" }

    // The open channel of a visible app already shows the message.
    if (PushPlugin.isShowing(server, channelId)) return
    if (event == "call" && PushPlugin.foreground) return

    ensureChannels(context)
    val isCall = event == "call"
    val id = if (isCall) callIdOf(server, channelId) else idOf(server, channelId)
    val text =
      when {
        isCall -> Store.label(context, "call", "Incoming call")
        n.has("body") && !n.isNull("body") -> n.getString("body")
        n.optBoolean("encrypted") -> Store.label(context, "encrypted", "Encrypted message")
        else -> Store.label(context, "attachment", "Sent a file")
      }
    val channelName = n.optString("channel_name").ifEmpty { null }
    val guildName = n.optString("guild_name").ifEmpty { null }
    val place = channelName?.let { if (guildName != null) "#$it · $guildName" else "#$it" }

    val builder =
      NotificationCompat.Builder(context, if (isCall) CHANNEL_CALLS else CHANNEL_MESSAGES)
        .setSmallIcon(R.drawable.ic_stat_rookla)
        .setAutoCancel(true)
        .setContentIntent(openIntent(context, id, server, channelId, guildId))
        .setDeleteIntent(dismissIntent(context, id))
        .setPriority(NotificationCompat.PRIORITY_HIGH)

    if (isCall) {
      builder
        .setCategory(NotificationCompat.CATEGORY_CALL)
        .setContentTitle(author)
        .setContentText(text)
        .setTimeoutAfter(CALL_TIMEOUT_MS)
        .setOngoing(true)
      val notification = builder.build()
      notification.flags = notification.flags or android.app.Notification.FLAG_INSISTENT
      post(context, id, notification)
      return
    }

    val lines = Store.addLine(context, id, author, text, System.currentTimeMillis())
    val me = Person.Builder().setName(Store.label(context, "you", "You")).build()
    val style = NotificationCompat.MessagingStyle(me)
    if (place != null) {
      style.setConversationTitle(place).setGroupConversation(true)
    }
    for ((who, line, at) in lines) {
      style.addMessage(line, at, Person.Builder().setName(who).build())
    }
    builder
      .setCategory(NotificationCompat.CATEGORY_MESSAGE)
      .setStyle(style)
      .setContentTitle(place ?: author)
      .setContentText(text)
      .setNumber(lines.size)
    post(context, id, builder.build())
  }

  /** Removes the notification of a channel (read on this or another device). */
  fun clear(context: Context, server: String, channelId: String) {
    val id = idOf(server, channelId)
    val manager = NotificationManagerCompat.from(context)
    manager.cancel(id)
    manager.cancel(callIdOf(server, channelId))
    Store.clearLines(context, id)
  }

  /** Removes everything shown and stored (signed out, or pushes turned off). */
  fun clearAll(context: Context) {
    NotificationManagerCompat.from(context).cancelAll()
    Store.clearAllLines(context)
  }

  private fun post(context: Context, id: Int, notification: android.app.Notification) {
    try {
      NotificationManagerCompat.from(context).notify(id, notification)
    } catch (e: SecurityException) {
      // POST_NOTIFICATIONS was not granted.
      Log.w(TAG, "notifications not allowed")
    }
  }

  private fun openIntent(context: Context, id: Int, server: String, channelId: String, guildId: String?): PendingIntent {
    val intent =
      (context.packageManager.getLaunchIntentForPackage(context.packageName) ?: Intent()).apply {
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        putExtra(EXTRA_SERVER, server)
        putExtra(EXTRA_CHANNEL, channelId)
        putExtra(EXTRA_ID, id)
        if (guildId != null) putExtra(EXTRA_GUILD, guildId)
      }
    return PendingIntent.getActivity(
      context,
      id,
      intent,
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
  }

  private fun dismissIntent(context: Context, id: Int): PendingIntent {
    val intent = Intent(context, DismissReceiver::class.java).putExtra(EXTRA_ID, id)
    return PendingIntent.getBroadcast(
      context,
      id,
      intent,
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
  }

  /** Creates (or renames) the two notification channels users can tune in the system settings. */
  fun ensureChannels(context: Context) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    val manager = context.getSystemService(NotificationManager::class.java) ?: return
    val messages =
      NotificationChannel(
        CHANNEL_MESSAGES,
        Store.label(context, "messagesChannel", "Messages"),
        NotificationManager.IMPORTANCE_HIGH,
      )
    val calls =
      NotificationChannel(
        CHANNEL_CALLS,
        Store.label(context, "callsChannel", "Calls"),
        NotificationManager.IMPORTANCE_HIGH,
      ).apply {
        setSound(
          RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE),
          AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build(),
        )
      }
    manager.createNotificationChannels(listOf(messages, calls))
  }
}
