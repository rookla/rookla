package org.rookla.push

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Forgets the lines of a notification the user swiped away. */
class DismissReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val id = intent.getIntExtra(Notifier.EXTRA_ID, 0)
    if (id != 0) Store.clearLines(context, id)
  }
}
