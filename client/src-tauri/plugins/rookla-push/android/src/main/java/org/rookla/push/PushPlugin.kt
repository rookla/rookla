package org.rookla.push

import android.app.Activity
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.webkit.WebView
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.firebase.messaging.FirebaseMessaging
import org.json.JSONObject
import org.unifiedpush.android.connector.UnifiedPush

@InvokeArg
class RegisterArgs {
  /** `fcm` or `unifiedpush`. */
  lateinit var kind: String
  /** UnifiedPush distributor package (required for `unifiedpush`). */
  var distributor: String? = null
}

@InvokeArg
class AnnouncedArgs {
  lateinit var apiUrl: String
}

@InvokeArg
class ConfigureArgs {
  /** Notification texts in the app's language (see `Store.label` keys). */
  var labels: Map<String, String>? = null
}

@InvokeArg
class FocusArgs {
  var server: String? = null
  var channelId: String? = null
}

@InvokeArg
class ClearArgs {
  lateinit var server: String
  lateinit var channelId: String
}

/**
 * Bridge between the web client and the native push receivers. The client
 * registers the endpoint returned by `register` with its home server and
 * listens for `registration` (the endpoint changed, e.g. a new FCM token) and
 * `opened` (a notification was tapped) events.
 */
@TauriPlugin
class PushPlugin(private val activity: Activity) : Plugin(activity) {
  companion object {
    private const val UNIFIEDPUSH_INSTANCE = "default"

    /** Whether the app's activity is visible. */
    @Volatile
    var foreground = false

    /** The channel the visible app shows (server to channel id). */
    @Volatile
    private var focused: Pair<String, String>? = null

    @Volatile
    private var instance: PushPlugin? = null

    /** A UnifiedPush `register` waiting for the distributor's endpoint. */
    private var pendingRegister: Invoke? = null

    /** How long a distributor may take; shorter than the client's own limit. */
    private const val REGISTER_TIMEOUT_MS = 25_000L

    /**
     * Gives up waiting. An endpoint that still comes is announced with a
     * `registration` event.
     */
    private val giveUp = Runnable { endPending("timeout", "timeout") }

    private fun endPending(message: String, code: String) {
      main.removeCallbacks(giveUp)
      val pending = pendingRegister
      pendingRegister = null
      pending?.reject(message, code)
    }

    private val main = Handler(Looper.getMainLooper())

    fun isShowing(server: String, channelId: String): Boolean = foreground && focused == Pair(server, channelId)

    /** A receiver got an endpoint (new or the same again) or lost it (`null`). */
    fun registrationChanged(registration: Registration?) {
      main.post {
        val pending = pendingRegister
        if (pending != null && registration?.kind == "unifiedpush") {
          main.removeCallbacks(giveUp)
          pendingRegister = null
          pending.resolve(JSObject(registration.toJson().toString()))
          return@post
        }
        instance?.trigger("registration", JSObject().put("registration", registration?.toJson() ?: JSONObject.NULL))
      }
    }

    fun registrationFailed(reason: String) {
      main.post { endPending("UnifiedPush registration failed: $reason", reason) }
    }
  }

  /** The notification target the app was opened with, until the client takes it. */
  private var opened: JSObject? = null

  override fun load(webView: WebView) {
    instance = this
    foreground = true
    handleIntent(activity.intent)
  }

  override fun onNewIntent(intent: Intent) {
    handleIntent(intent)
  }

  override fun onResume() {
    foreground = true
    // Its channel is on screen again: what came meanwhile is seen now.
    focused?.let { (server, channelId) -> Notifier.clear(activity, server, channelId) }
  }

  override fun onPause() {
    foreground = false
  }

  override fun onDestroy() {
    if (instance === this) instance = null
    foreground = false
  }

  private fun handleIntent(intent: Intent?) {
    val server = intent?.getStringExtra(Notifier.EXTRA_SERVER) ?: return
    val channelId = intent.getStringExtra(Notifier.EXTRA_CHANNEL) ?: return
    val target = JSObject().put("server", server).put("channelId", channelId)
    intent.getStringExtra(Notifier.EXTRA_GUILD)?.let { target.put("guildId", it) }
    // Consumed: a recreated activity must not open it again.
    intent.removeExtra(Notifier.EXTRA_SERVER)
    intent.removeExtra(Notifier.EXTRA_CHANNEL)
    intent.removeExtra(Notifier.EXTRA_GUILD)
    Store.clearLines(activity, Notifier.idOf(server, channelId))
    opened = target
    trigger("opened", target)
  }

  /** What this device can do: FCM in this build, installed UnifiedPush distributors, the registration. */
  @Command
  fun status(invoke: Invoke) {
    val distributors = JSArray()
    val pm = activity.packageManager
    for (id in UnifiedPush.getDistributors(activity)) {
      val name =
        try {
          pm.getApplicationLabel(pm.getApplicationInfo(id, 0)).toString()
        } catch (e: Exception) {
          id
        }
      distributors.put(JSObject().put("id", id).put("name", name))
    }
    invoke.resolve(
      JSObject()
        .put("fcm", Fcm.configured)
        .put("distributors", distributors)
        .put("registration", Store.registration(activity)?.toJson() ?: JSONObject.NULL),
    )
  }

  @Command
  fun current(invoke: Invoke) {
    invoke.resolve(JSObject().put("registration", Store.registration(activity)?.toJson() ?: JSONObject.NULL))
  }

  /** Registers with FCM or a UnifiedPush distributor; resolves with the registration. */
  @Command
  fun register(invoke: Invoke) {
    val args = invoke.parseArgs(RegisterArgs::class.java)
    when (args.kind) {
      "fcm" -> registerFcm(invoke)
      "unifiedpush" -> {
        val distributor = args.distributor
        if (distributor.isNullOrEmpty()) return invoke.reject("distributor missing", "invalid_args")
        // FCM keeps working until the distributor's endpoint is here (see
        // UnifiedPushService). Another distributor's doesn't: it is gone
        // with the change, so nobody may count on it.
        val current = Store.registration(activity)
        if (current?.kind == "unifiedpush" && current.distributor != distributor) {
          Store.saveRegistration(activity, null)
        }
        endPending("superseded", "superseded")
        pendingRegister = invoke
        main.postDelayed(giveUp, REGISTER_TIMEOUT_MS)
        UnifiedPush.saveDistributor(activity, distributor)
        UnifiedPush.register(activity, UNIFIEDPUSH_INSTANCE, "Rookla", null)
      }
      else -> invoke.reject("unknown kind", "invalid_args")
    }
  }

  private fun registerFcm(invoke: Invoke) {
    if (Fcm.app(activity) == null) return invoke.reject("this build has no Firebase project", "fcm_unavailable")
    val set =
      try {
        FcmKeys.ensure(activity)
      } catch (e: Exception) {
        return invoke.reject("could not create the push keys: ${e.message}", "fcm_keys")
      }
    val messaging = FirebaseMessaging.getInstance()
    messaging.isAutoInitEnabled = true
    messaging.token.addOnCompleteListener { task ->
      val token = if (task.isSuccessful) task.result else null
      if (token == null) {
        invoke.reject(task.exception?.message ?: "no FCM token", "fcm_failed")
        return@addOnCompleteListener
      }
      val registration = Registration("fcm", token, set.p256dh, set.auth, null)
      Store.saveRegistration(activity, registration)
      // Only now: until here UnifiedPush keeps working.
      dropUnifiedPush()
      invoke.resolve(JSObject(registration.toJson().toString()))
    }
  }

  /** Also ends a registration whose endpoint hasn't come yet. */
  private fun dropUnifiedPush() {
    endPending("superseded", "superseded")
    if (UnifiedPush.getSavedDistributor(activity) == null) return
    UnifiedPush.unregister(activity, UNIFIEDPUSH_INSTANCE)
    UnifiedPush.removeDistributor(activity)
  }

  /** The home server at this API URL knows the current registration. */
  @Command
  fun announced(invoke: Invoke) {
    Store.saveApiUrl(activity, invoke.parseArgs(AnnouncedArgs::class.java).apiUrl)
    invoke.resolve()
  }

  /** Stops receiving pushes on this device and removes what they left. */
  @Command
  fun unregister(invoke: Invoke) {
    if (Store.registration(activity)?.kind == "fcm") Fcm.drop(activity)
    Store.saveRegistration(activity, null)
    dropUnifiedPush()
    Store.saveApiUrl(activity, null)
    Notifier.clearAll(activity)
    invoke.resolve()
  }

  @Command
  fun configure(invoke: Invoke) {
    val args = invoke.parseArgs(ConfigureArgs::class.java)
    args.labels?.let {
      Store.saveLabels(activity, JSONObject(it))
      Notifier.ensureChannels(activity)
    }
    invoke.resolve()
  }

  /** The channel the app shows now (none: both null); its pushes aren't shown while visible. */
  @Command
  fun focus(invoke: Invoke) {
    val args = invoke.parseArgs(FocusArgs::class.java)
    val server = args.server
    val channelId = args.channelId
    focused = if (server != null && channelId != null) Pair(server, channelId) else null
    if (focused != null) Notifier.clear(activity, server!!, channelId!!)
    invoke.resolve()
  }

  /** Removes a channel's notification (it was read). */
  @Command
  fun clear(invoke: Invoke) {
    val args = invoke.parseArgs(ClearArgs::class.java)
    Notifier.clear(activity, args.server, args.channelId)
    invoke.resolve()
  }

  /** The notification target the app was opened with (once), or null. */
  @Command
  fun takeOpened(invoke: Invoke) {
    val target = opened
    opened = null
    invoke.resolve(JSObject().put("target", target ?: JSONObject.NULL))
  }
}
