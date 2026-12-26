package org.rookla.push

import android.util.Log
import kotlin.concurrent.thread
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage

/** Events from the UnifiedPush distributor; the connector decrypts messages (RFC 8291). */
class UnifiedPushService : PushService() {
  override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
    val keys = endpoint.pubKeySet ?: return PushPlugin.registrationFailed("no_keys")
    val registration =
      Registration("unifiedpush", endpoint.url, keys.pubKey, keys.auth, UnifiedPush.getAckDistributor(this))
    val previous = Store.registration(this)
    Store.saveRegistration(this, registration)
    PushPlugin.registrationChanged(registration)
    // Replaced now that this one works.
    if (previous?.kind == "fcm") Fcm.drop(this)
    if (previous != null && previous.kind == registration.kind && previous != registration) {
      val context = applicationContext
      thread { HomeServer.move(context, previous, registration) }
    }
  }

  override fun onMessage(message: PushMessage, instance: String) {
    if (!message.decrypted) {
      Log.w("RooklaPush", "dropped a UnifiedPush message that could not be decrypted")
      return
    }
    Notifier.show(this, message.content)
  }

  override fun onRegistrationFailed(reason: FailedReason, instance: String) {
    PushPlugin.registrationFailed(reason.name.lowercase())
  }

  override fun onUnregistered(instance: String) {
    // After a change to FCM this is only the end of the old one.
    if (Store.registration(this)?.kind == "fcm") return
    Store.saveRegistration(this, null)
    PushPlugin.registrationChanged(null)
  }
}
