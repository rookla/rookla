package org.rookla.push

import android.content.Context
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions

/** Firebase, initialized from the build's configuration (see build.gradle.kts). */
object Fcm {
  /** Key-manager instance holding the FCM device keys (UnifiedPush uses its own). */
  const val KEY_INSTANCE = "rookla-fcm"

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
}
