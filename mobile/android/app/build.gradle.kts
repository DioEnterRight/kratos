plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// a path that leads nowhere must not quietly become a debug signature: such an APK cannot update an installed one
val releaseKeystore: String? = System.getenv("KRATOS_KEYSTORE_FILE")?.takeIf { it.isNotBlank() }
    ?.also { require(file(it).exists()) { "KRATOS_KEYSTORE_FILE does not exist: ${file(it)}" } }

/** The version of the whole workspace, so a build without a tag names the source it came from. */
val workspaceVersion: String = rootProject.file("../../Cargo.toml").takeIf { it.exists() }?.readText()
    ?.let { Regex("(?s)\\[workspace\\.package].*?\nversion\\s*=\\s*\"([^\"]+)\"").find(it)?.groupValues?.get(1) } ?: "0.0.0"

android {
    namespace = "app.kratos.mobile"
    compileSdk {
        version = release(37) { minorApiLevel = 2 } // Compose 1.13 needs 37.1 or later
    }

    defaultConfig {
        applicationId = "app.kratos.mobile"
        minSdk = 26
        targetSdk = 36
        versionCode = (System.getenv("KRATOS_VERSION_CODE") ?: "1").toInt()
        versionName = System.getenv("KRATOS_VERSION_NAME") ?: workspaceVersion
    }

    signingConfigs {
        if (releaseKeystore != null) {
            create("release") {
                storeFile = file(releaseKeystore)
                storePassword = System.getenv("KRATOS_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("KRATOS_KEY_ALIAS")
                keyPassword = System.getenv("KRATOS_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            // Debug key unless signing secrets exist (CI artifacts only; not for store use).
            signingConfig = if (releaseKeystore != null) signingConfigs.getByName("release") else signingConfigs.getByName("debug")
        }
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    lint {
        abortOnError = true
        warningsAsErrors = false
        checkReleaseBuilds = false
    }

    packaging { resources.excludes += setOf("/META-INF/{AL2.0,LGPL2.1}", "/META-INF/*.version") }
}


tasks.withType<Test>().configureEach {
    // the link URL changes every run: it must be an input, or a cached result would stand in for the e2e test
    inputs.property("kratosLinkUrl", System.getenv("KRATOS_LINK_URL") ?: "")
    systemProperty("kratos.vectors", rootProject.file("../protocol/vectors.json").absolutePath)
    environment("KRATOS_LINK_URL", System.getenv("KRATOS_LINK_URL") ?: "")
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2026.12.00"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.animation:animation")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.13.1")
    implementation("androidx.core:core-ktx:1.20.0")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.11.1")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.11.0")
    implementation("com.squareup.okhttp3:okhttp:5.5.1")
    implementation("com.google.android.gms:play-services-code-scanner:16.1.0")

    testImplementation("junit:junit:4.13.2")
    testImplementation("com.squareup.okhttp3:mockwebserver3:5.5.1")
    testImplementation("org.json:json:20261213")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.11.0")
}
