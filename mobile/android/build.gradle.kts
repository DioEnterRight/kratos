// AGP 9 has built-in Kotlin (2.2.10 by default); the classpath entries move it to the version the
// current libraries are built with and keep the Compose compiler plugin on the same one.
buildscript {
    repositories { google(); mavenCentral() }
    dependencies {
        classpath("org.jetbrains.kotlin:kotlin-gradle-plugin:2.4.21")
        classpath("org.jetbrains.kotlin:compose-compiler-gradle-plugin:2.4.21")
    }
}
plugins {
    id("com.android.application") version "9.5.3" apply false
}
