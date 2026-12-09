fn main() {
    // Clés publiques de signature des licences et URL de l'API : fixées au build.
    println!("cargo:rerun-if-env-changed=TANZEN_LICENSE_KEYS");
    println!("cargo:rerun-if-env-changed=TANZEN_API_BASE_URL");
    tauri_build::build()
}
