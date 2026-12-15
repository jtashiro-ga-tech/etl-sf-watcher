#!/bin/bash
set -euo pipefail

echo "🚀 Installing Salesforce ETL Watcher (macOS)..."

APP_DIR="$HOME/Library/Application Support/ETLWatcher"
BIN_PATH="$APP_DIR/sf_watcher"
TMP_BIN_PATH="$APP_DIR/sf_watcher.tmp"
ENV_PATH="$APP_DIR/.env"
PLIST_PATH="$HOME/Library/LaunchAgents/com.ram-service-excellence.etlwatcher.plist"
LOG_DIR="$HOME/Library/Logs/ETLWatcher"
LABEL="com.ram-service-excellence.etlwatcher"

DEFAULT_SERVER_URL="https://etl.ram-service-excellence.com/api/upload"
BINARY_URL="https://github.com/jtashiro-ga-tech/etl-sf-watcher/raw/refs/heads/main/sf_watcher"

mkdir -p "$APP_DIR"
mkdir -p "$HOME/Library/LaunchAgents"
mkdir -p "$LOG_DIR"

# Handle SECRET_TOKEN for the .env file
INCOMING_TOKEN="${SECRET_TOKEN:-${1:-}}"
if [ -z "$INCOMING_TOKEN" ] && [ -f "$ENV_PATH" ]; then
    INCOMING_TOKEN=$(grep -E '^SECRET_TOKEN=' "$ENV_PATH" | head -n 1 | cut -d '=' -f2- | tr -d '"' | tr -d "'")
fi

if [ -z "$INCOMING_TOKEN" ]; then
    echo "❌ Error: SECRET_TOKEN is required for new installations."
    echo "Run: curl -fsSL https://github.com/jtashiro-ga-tech/etl-sf-watcher/raw/refs/heads/main/install.sh | SECRET_TOKEN=\"YOUR_TOKEN\" bash"
    exit 1
fi

# Write .env file safely
echo "🔐 Configuring environment variables..."
printf 'SERVER_URL="%s"\nSECRET_TOKEN="%s"\n' "$DEFAULT_SERVER_URL" "$INCOMING_TOKEN" > "$ENV_PATH"
chmod 600 "$ENV_PATH"

# Download binary to a temp file first (fail on HTTP errors)
echo "⬇️  Downloading background service..."
curl -fsSL -o "$TMP_BIN_PATH" "$BINARY_URL"
if [ ! -s "$TMP_BIN_PATH" ]; then
    rm -f "$TMP_BIN_PATH"
    echo "❌ Error: Downloaded binary is empty."
    exit 1
fi

# Unload existing agent before swapping the binary on disk
launchctl unload "$PLIST_PATH" 2>/dev/null || true

mv -f "$TMP_BIN_PATH" "$BIN_PATH"
chmod +x "$BIN_PATH"
xattr -d com.apple.quarantine "$BIN_PATH" 2>/dev/null || true

# Generate the LaunchAgent .plist file
echo "⚙️  Configuring launchd daemon..."
cat << EOF > "$PLIST_PATH"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>$LABEL</string>
    <key>ProgramArguments</key>
    <array>
        <string>$BIN_PATH</string>
    </array>
    <key>WorkingDirectory</key>
    <string>$APP_DIR</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>$LOG_DIR/sf_watcher.log</string>
    <key>StandardErrorPath</key>
    <string>$LOG_DIR/sf_watcher_error.log</string>
</dict>
</plist>
EOF

launchctl load "$PLIST_PATH"
sleep 1

if launchctl list | grep -q "$LABEL"; then
    echo "✅ Installation complete! The watcher is running in the background."
    echo "📄 Logs: $LOG_DIR/sf_watcher.log"
else
    echo "⚠️  Service was loaded, but may have exited. Check: $LOG_DIR/sf_watcher_error.log"
    exit 1
fi
