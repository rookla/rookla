package org.rookla.push

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import com.google.crypto.tink.apps.fixed_webpush.WebPushHybridDecrypt
import java.math.BigInteger
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.SecureRandom
import java.security.interfaces.ECPrivateKey
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import java.security.spec.PKCS8EncodedKeySpec
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The RFC 8291 keys of the FCM registration: a P-256 key pair and an auth
 * secret. UnifiedPush's key manager can't hold them (its key table only
 * accepts instances it registered itself), so they live here: the private
 * key wrapped with an Android Keystore AES key, everything in the app's
 * private storage. Decryption uses the same Tink Web Push code as the
 * UnifiedPush connector.
 */
object FcmKeys {
  private const val PREFS = "rookla_push_fcm"
  private const val PUBLIC = "public"
  private const val AUTH = "auth"
  private const val PRIVATE = "private"
  private const val IV = "iv"
  private const val WRAP_ALIAS = "rookla-fcm-wrap"
  private const val B64 = Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP

  data class PublicSet(val p256dh: String, val auth: String)

  private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

  /** The public keys, generating a new set if there is none or it can't be used any more. */
  fun ensure(context: Context): PublicSet {
    publicSet(context)?.takeIf { privateKey(context) != null }?.let { return it }
    generate(context)
    return publicSet(context) ?: throw IllegalStateException("FCM keys missing after generating them")
  }

  fun publicSet(context: Context): PublicSet? {
    val prefs = prefs(context)
    val public = prefs.getString(PUBLIC, null) ?: return null
    val auth = prefs.getString(AUTH, null) ?: return null
    return PublicSet(public, auth)
  }

  /** Decrypts an RFC 8291 (aes128gcm) push body. */
  fun decrypt(context: Context, sealed: ByteArray): ByteArray {
    val set = publicSet(context) ?: throw IllegalStateException("no FCM keys")
    val private = privateKey(context) ?: throw IllegalStateException("FCM private key unreadable")
    return WebPushHybridDecrypt.Builder()
      .withAuthSecret(Base64.decode(set.auth, B64))
      .withRecipientPublicKey(Base64.decode(set.p256dh, B64))
      .withRecipientPrivateKey(private)
      .build()
      .decrypt(sealed, null)
  }

  fun delete(context: Context) {
    prefs(context).edit().clear().apply()
    try {
      keyStore().deleteEntry(WRAP_ALIAS)
    } catch (e: Exception) {
      // Nothing to delete.
    }
  }

  private fun generate(context: Context) {
    val generator = KeyPairGenerator.getInstance("EC")
    generator.initialize(ECGenParameterSpec("secp256r1"))
    val pair = generator.generateKeyPair()
    val auth = ByteArray(16).also { SecureRandom().nextBytes(it) }
    val cipher = Cipher.getInstance("AES/GCM/NoPadding")
    cipher.init(Cipher.ENCRYPT_MODE, wrapKey())
    val wrapped = cipher.doFinal(pair.private.encoded)
    prefs(context)
      .edit()
      .putString(PUBLIC, Base64.encodeToString(uncompressed(pair.public as ECPublicKey), B64))
      .putString(AUTH, Base64.encodeToString(auth, B64))
      .putString(PRIVATE, Base64.encodeToString(wrapped, B64))
      .putString(IV, Base64.encodeToString(cipher.iv, B64))
      .commit()
  }

  private fun privateKey(context: Context): ECPrivateKey? {
    val prefs = prefs(context)
    val wrapped = prefs.getString(PRIVATE, null) ?: return null
    val iv = prefs.getString(IV, null) ?: return null
    return try {
      val key = keyStore().getKey(WRAP_ALIAS, null) as SecretKey? ?: return null
      val cipher = Cipher.getInstance("AES/GCM/NoPadding")
      cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, Base64.decode(iv, B64)))
      val encoded = cipher.doFinal(Base64.decode(wrapped, B64))
      KeyFactory.getInstance("EC").generatePrivate(PKCS8EncodedKeySpec(encoded)) as ECPrivateKey
    } catch (e: Exception) {
      null
    }
  }

  private fun keyStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

  /** The AES key wrapping the private key; created on first use, never leaves the Keystore. */
  private fun wrapKey(): SecretKey {
    (keyStore().getKey(WRAP_ALIAS, null) as SecretKey?)?.let { return it }
    val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
    generator.init(
      KeyGenParameterSpec.Builder(WRAP_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .setKeySize(256)
        .build(),
    )
    return generator.generateKey()
  }

  /** 0x04 || X || Y, each coordinate 32 bytes. */
  private fun uncompressed(key: ECPublicKey): ByteArray {
    val out = ByteArray(65)
    out[0] = 4
    coordinate(key.w.affineX).copyInto(out, 1)
    coordinate(key.w.affineY).copyInto(out, 33)
    return out
  }

  private fun coordinate(value: BigInteger): ByteArray {
    val bytes = value.toByteArray()
    return when {
      bytes.size == 32 -> bytes
      bytes.size > 32 -> bytes.copyOfRange(bytes.size - 32, bytes.size)
      else -> ByteArray(32 - bytes.size) + bytes
    }
  }
}
