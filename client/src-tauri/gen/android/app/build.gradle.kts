import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// Release signing: the keystore stays outside the repository. Set
// ROOKLA_ANDROID_KEYSTORE (path), ROOKLA_ANDROID_KEYSTORE_PASSWORD,
// ROOKLA_ANDROID_KEY_ALIAS and ROOKLA_ANDROID_KEY_PASSWORD (environment or
// Gradle properties); without them release builds are unsigned.
fun signingValue(name: String): String? =
    (project.findProperty(name) as String?) ?: System.getenv(name)?.takeIf { it.isNotEmpty() }

android {
    compileSdk = 37
    namespace = "org.rookla.app"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "org.rookla.app"
        minSdk = 24
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
        // In-app updates (AppUpdate.kt): on in release builds signed with the
        // release key, off otherwise. ROOKLA_ANDROID_UPDATE_URL points them at
        // another release feed (GitHub's "latest release" JSON format).
        buildConfigField("boolean", "UPDATE_CHECK", "false")
        val updateUrl = signingValue("ROOKLA_ANDROID_UPDATE_URL")
            ?: "https://api.github.com/repos/rookla/rookla/releases/latest"
        buildConfigField("String", "UPDATE_URL", "\"$updateUrl\"")
    }
    val keystore = signingValue("ROOKLA_ANDROID_KEYSTORE")
    if (keystore != null) {
        signingConfigs {
            create("release") {
                storeFile = file(keystore)
                storePassword = signingValue("ROOKLA_ANDROID_KEYSTORE_PASSWORD")
                keyAlias = signingValue("ROOKLA_ANDROID_KEY_ALIAS")
                keyPassword = signingValue("ROOKLA_ANDROID_KEY_PASSWORD")
            }
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            // ROOKLA_ANDROID_UPDATE_TEST=1 turns update checks on for a local
            // test against ROOKLA_ANDROID_UPDATE_URL.
            buildConfigField("boolean", "UPDATE_CHECK", (signingValue("ROOKLA_ANDROID_UPDATE_TEST") != null).toString())
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            if (keystore != null) signingConfig = signingConfigs.getByName("release")
            buildConfigField("boolean", "UPDATE_CHECK", (keystore != null).toString())
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))
