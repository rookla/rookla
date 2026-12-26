package org.rookla.push

import android.content.Context
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.messaging.FirebaseMessaging

/** Firebase, initialized from the build's configuration (see build.gradle.kts). */
object Fcm {
  val configured: Boolean
    get() = BuildConfig.FCM_APP_ID.isNotEmpty()

  /** The default Firebase app, or null when this build has no Firebase project. */
  fun app(context: Context): FirebaseApp? {
    if (!configured) return null
    FirebaseApp.getApps(context).firstOrNull { it.name == FirebaseApp.DEFAULT_APP_NAME }?.let { return it }
    val options =
      FirebaseOptions.Builder()
        .setApplicationId(BuildConfig.FCM_APP_ID)
        .setApiKey(BuildConfig.FCM_API_KEY)
        .setProjectId(BuildConfig.FCM_PROJECT_ID)
        .setGcmSenderId(BuildConfig.FCM_SENDER_ID)
        .build()
    return FirebaseApp.initializeApp(context.applicationContext, options)
  }

  /** Stops receiving FCM pushes and forgets their keys. */
  fun drop(context: Context) {
    if (app(context) != null) {
      FirebaseMessaging.getInstance().isAutoInitEnabled = false
      FirebaseMessaging.getInstance().deleteToken()
    }
    FcmKeys.delete(context)
  }
}
