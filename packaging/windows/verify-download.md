## Install on Windows

Run `kratos-setup.exe`. It installs for your user only, with no administrator prompt, and upgrades an existing installation in place. Uninstall it from Settings > Apps; your data in `%APPDATA%\Kratos` is kept unless you choose to delete it.

Prefer no installer? Download `kratos.exe` and `kratos.com` into one folder.

## Verify your download

The Windows files are **not code-signed**, so SmartScreen may show "Windows protected your PC" the first time. Check the file before you run it:

```powershell
# 1. The hash must match the line for this file in SHA256SUMS
(Get-FileHash .\kratos-setup.exe -Algorithm SHA256).Hash.ToLower()

# 2. The file must come from this repository's own build (GitHub CLI)
gh attestation verify .\kratos-setup.exe -R DioEnterRight/kratos
```

If both checks pass, choose **More info > Run anyway**. If either fails, delete the file.

The phone packages each have their own checksum file (`kratos-android.apk.sha256`, `kratos-ios-unsigned.ipa.sha256`).
