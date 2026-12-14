plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("org.jetbrains.kotlin.plugin.serialization")
}

val workspaceVersion: String =
    file("../../../Cargo.toml").readText()
        .substringAfter("[workspace.package]")
        .let { Regex("(?m)^version\\s*=\\s*\"([^\"]+)\"").find(it) }
        ?.groupValues?.get(1)
        ?: throw GradleException("missing [workspace.package] version in workspace Cargo.toml")

val workspaceVersionCode: Int =
    workspaceVersion.split(".").map { it.toInt() }
        .let { (major, minor, patch) -> major * 10_000 + minor * 100 + patch }

// Release signing key: the tablet only accepts updates signed with the key
// already installed, so CI restores it from a secret (PULPIT_KEYSTORE). Keep
// this explicit - relying on ~/.android/debug.keystore once made CI sign every
// release with a fresh key. Without the variable, release uses the debug key.
val deckKeystore: String? = System.getenv("PULPIT_KEYSTORE")?.takeIf { it.isNotBlank() }

android {
    namespace = "app.pulpit.mobile"
    compileSdk = 34

    defaultConfig {
        applicationId = "app.pulpit.mobile"
        minSdk = 24
        targetSdk = 34
        versionCode = workspaceVersionCode
        versionName = workspaceVersion
    }

    signingConfigs {
        if (deckKeystore != null) {
            create("deck") {
                storeFile = file(deckKeystore)
                storePassword = System.getenv("PULPIT_KEYSTORE_PASSWORD") ?: "android"
                keyAlias = System.getenv("PULPIT_KEY_ALIAS") ?: "androiddebugkey"
                keyPassword = System.getenv("PULPIT_KEY_PASSWORD") ?: "android"
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = signingConfigs.getByName(if (deckKeystore != null) "deck" else "debug")
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    sourceSets.getByName("test") {
        resources.srcDir("../../../crates/proto/tests/fixtures")
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.09.02"))
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.activity:activity-compose:1.9.2")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.6")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.6")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("org.jetbrains.kotlinx:kotlinx-serialization-json:1.13.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.11.0")
    testImplementation("junit:junit:4.13.2")
}
