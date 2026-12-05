package org.rookla.push

import android.util.Base64
import android.util.Log
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import org.unifiedpush.android.connector.keys.DefaultKeyManager

/**
 * Receives FCM data messages from the push gateway: `{"p": <RFC 8291
 * aes128gcm body, base64url>}`, encrypted for this device's FCM keys.
 */
class FcmService : FirebaseMessagingService() {
  override fun onCreate() {
    Fcm.app(this)
    super.onCreate()
  }

  override fun onMessageReceived(message: RemoteMessage) {
    val payload = message.data["p"] ?: return
    val sealed =
      try {
        Base64.decode(payload, Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP)
      } catch (e: IllegalArgumentException) {
        return
      }
    val plaintext =
      try {
        DefaultKeyManager(this).decrypt(Fcm.KEY_INSTANCE, sealed)
      } catch (e: Exception) {
        Log.w("RooklaPush", "could not decrypt an FCM push")
        null
      } ?: return
    Notifier.show(this, plaintext)
  }

  override fun onNewToken(token: String) {
    val current = Store.registration(this) ?: return
    if (current.kind != "fcm" || current.endpoint == token) return
    val updated = current.copy(endpoint = token)
    Store.saveRegistration(this, updated)
    PushPlugin.registrationChanged(updated)
  }
}
