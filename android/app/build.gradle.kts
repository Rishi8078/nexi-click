plugins { id("com.android.application") }

android {
    namespace = "app.nexiclick"
    compileSdk = 36
    defaultConfig {
        applicationId = "app.nexiclick"
        minSdk = 29 // SslCertificate.getX509Certificate, to check the PC's certificate
        targetSdk = 36
        versionCode = 1
        versionName = "0.1"
    }
}

dependencies {
    // Google's QR scanner screen: runs in Play services, so the app needs no camera permission.
    implementation("com.google.android.gms:play-services-code-scanner:16.1.0")
}
