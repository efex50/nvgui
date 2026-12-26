# Konteynerde gerçek sshd + kesilebilir vekil kurar; `ssh` sarmalayıcısını PATH'e koyar.
# Önce SSH_PORT (istemcinin bağlandığı) ve SSHD_PORT verilir. PROXY: vekilin süreç numarası.
SSHD="$XDG_RUNTIME_DIR/sshd"
mkdir -p "$SSHD/rt" "$HOME/.ssh" /run/sshd
chmod 700 "$SSHD/rt"
chmod 700 "$HOME/.ssh"
ssh-keygen -q -t ed25519 -N '' -f "$SSHD/host"
ssh-keygen -q -t ed25519 -N '' -f "$SSHD/id"
cp "$SSHD/id.pub" "$SSHD/authorized"
chmod 600 "$SSHD/authorized"
# Konteynerin root hesabı kilitli gelir; parolasız ama anahtarla girilebilir yap.
[ -f /run/.containerenv ] || { echo "bu senaryo yalnızca konteynerde koşar" >&2; exit 1; }
usermod -p '*' root
cat > "$SSHD/conf" <<C
Port $SSHD_PORT
ListenAddress 127.0.0.1
HostKey $SSHD/host
AuthorizedKeysFile $SSHD/authorized
PasswordAuthentication no
StrictModes no
PerSourcePenalties no
PidFile none
SetEnv XDG_RUNTIME_DIR=$SSHD/rt NVGUI_LUA_DIR=/work LANG=C.UTF-8 GDK_BACKEND=wayland NO_AT_BRIDGE=1 NVGUI_LOG=info
C
/usr/sbin/sshd -D -e -f "$SSHD/conf" 2>"$OUT/sshd.log" &
track_pid $!
python3 "$E2E_DIR/cut_proxy.py" "$SSH_PORT" "$SSHD_PORT" 20 "$OUT/bytes" 2>"$OUT/proxy.log" &
PROXY=$!
track_pid "$PROXY"
# ssh ev dizinini HOME'dan değil parola dosyasından okur; ayarlar bir sarmalayıcıyla verilir.
mkdir -p "$SSHD/bin"
cat > "$SSHD/bin/ssh" <<C
#!/bin/sh
exec /usr/bin/ssh -F none -i $SSHD/id -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "\$@"
C
chmod +x "$SSHD/bin/ssh"
export PATH="$SSHD/bin:$PATH"
wait_for 5 sh -c "ssh -p $SSH_PORT root@127.0.0.1 true"

