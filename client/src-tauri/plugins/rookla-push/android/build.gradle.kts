import groovy.json.JsonSlurper
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

// Firebase Cloud Messaging is optional: point ROOKLA_GOOGLE_SERVICES (Gradle
// property or environment variable) at the Firebase project's
// google-services.json. Without it the app offers UnifiedPush only. The file
// is read at build time and never committed.
data class FcmConfig(val appId: String, val apiKey: String, val projectId: String, val senderId: String)

fun fcmConfig(): FcmConfig {
    val path = (findProperty("ROOKLA_GOOGLE_SERVICES") as String?) ?: System.getenv("ROOKLA_GOOGLE_SERVICES")
    if (path.isNullOrBlank()) return FcmConfig("", "", "", "")
    @Suppress("UNCHECKED_CAST")
    val json = JsonSlurper().parse(file(path)) as Map<String, Any?>
    val project = json["project_info"] as Map<String, Any?>
    @Suppress("UNCHECKED_CAST")
    val clients = json["client"] as List<Map<String, Any?>>
    val client = clients.firstOrNull {
        val info = (it["client_info"] as Map<String, Any?>)["android_client_info"] as Map<String, Any?>
        info["package_name"] == "org.rookla.app"
    } ?: throw GradleException("$path has no Android app org.rookla.app")
    @Suppress("UNCHECKED_CAST")
    val keys = client["api_key"] as List<Map<String, Any?>>
    return FcmConfig(
        appId = (client["client_info"] as Map<String, Any?>)["mobilesdk_app_id"] as String,
        apiKey = keys.first()["current_key"] as String,
        projectId = project["project_id"] as String,
        senderId = project["project_number"] as String,
    )
}

val fcm = fcmConfig()

android {
    namespace = "org.rookla.push"
    compileSdk = 36

    defaultConfig {
        minSdk = 24
        consumerProguardFiles("consumer-rules.pro")
        buildConfigField("String", "FCM_APP_ID", "\"${fcm.appId}\"")
        buildConfigField("String", "FCM_API_KEY", "\"${fcm.apiKey}\"")
        buildConfigField("String", "FCM_PROJECT_ID", "\"${fcm.projectId}\"")
        buildConfigField("String", "FCM_SENDER_ID", "\"${fcm.senderId}\"")
    }

    buildFeatures {
        buildConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.17.0")
    implementation("org.unifiedpush.android:connector:3.3.6")
    // Web Push decryption for the FCM keys (FcmKeys); the connector bundles
    // the decrypter but only has Tink at runtime. Keep the versions in step.
    implementation("com.google.crypto.tink:tink:1.24.0")
    implementation("com.google.firebase:firebase-messaging:26.0.2")
    implementation(project(":tauri-android"))
}
