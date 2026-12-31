<?php
declare(strict_types=1);

require_once __DIR__ . '/config.php';

// CORS headers
header('Access-Control-Allow-Origin: *');
header('Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS');
header('Access-Control-Allow-Headers: Content-Type, Authorization');
header('Content-Type: application/json; charset=utf-8');

if ($_SERVER['REQUEST_METHOD'] === 'OPTIONS') {
    http_response_code(204);
    exit;
}

// ---------- Helpers ----------

function now_ms(): int {
    return (int) round(microtime(true) * 1000);
}

function respond(int $status, array $payload): never {
    http_response_code($status);
    echo json_encode($payload, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES);
    exit;
}

function json_body(): array {
    $raw = file_get_contents('php://input');
    if ($raw === false || trim($raw) === '') {
        return [];
    }
    $data = json_decode($raw, true);
    return is_array($data) ? $data : [];
}

function get_bearer_token(): ?string {
    $header = $_SERVER['HTTP_AUTHORIZATION'] ?? $_SERVER['REDIRECT_HTTP_AUTHORIZATION'] ?? '';
    if ($header === '' && function_exists('apache_request_headers')) {
        $all = apache_request_headers();
        $header = $all['Authorization'] ?? $all['authorization'] ?? '';
    }
    if (str_starts_with($header, 'Bearer ')) {
        return trim(substr($header, 7));
    }
    return null;
}

function normalize_alias(string $input): ?string {
    $s = strtolower(trim($input));
    if (str_contains($s, '@')) {
        [$local, $domain] = explode('@', $s, 2);
        if ($domain !== 'myldesk') {
            return null;
        }
    } else {
        $local = $s;
    }
    if (strlen($local) < 3 || strlen($local) > 32) {
        return null;
    }
    if (!preg_match('/^[a-z0-9][a-z0-9._-]*[a-z0-9]$/', $local)) {
        return null;
    }
    return $local . '@myldesk';
}

function normalize_device_id(string $input): ?string {
    $clean = preg_replace('/[\s_-]+/', '', trim($input)) ?? '';
    if (strlen($clean) === 16 && ctype_digit($clean) && $clean[0] !== '0') {
        return $clean;
    }
    return null;
}

function format_device_id(string $id): string {
    if (strlen($id) !== 16) {
        return $id;
    }
    return substr($id, 0, 4) . ' ' . substr($id, 4, 4) . ' ' . substr($id, 8, 4) . ' ' . substr($id, 12, 4);
}

function validate_email_addr(string $input): ?string {
    $s = strtolower(trim($input));
    if (strlen($s) < 5 || strlen($s) > 254 || filter_var($s, FILTER_VALIDATE_EMAIL) === false) {
        return null;
    }
    return $s;
}

function mask_email_addr(string $email): string {
    if (!str_contains($email, '@')) {
        return '***';
    }
    [$local, $domain] = explode('@', $email, 2);
    $len = strlen($local);
    if ($len <= 2) {
        return ($local[0] ?? '*') . '***@' . $domain;
    }
    return $local[0] . '***' . $local[$len - 1] . '@' . $domain;
}

function generate_recovery_key_64(): string {
    $alphabet = '23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';
    $max = strlen($alphabet) - 1;
    $out = '';
    for ($i = 0; $i < 64; $i++) {
        $out .= $alphabet[random_int(0, $max)];
    }
    return $out;
}

function normalize_recovery_key(string $input): string {
    return preg_replace('/[\s_-]+/', '', trim($input)) ?? '';
}

function format_recovery_key(string $raw): string {
    return implode('-', str_split(normalize_recovery_key($raw), 16));
}

function generate_otp_6(): string {
    return str_pad((string) random_int(0, 999999), 6, '0', STR_PAD_LEFT);
}

function send_utf8_mail(PDO $db, string $to, string $subject, string $body, string $kind): bool {
    $headers = implode("\r\n", [
        'From: ' . MYL_MAIL_FROM,
        'Reply-To: noreply@muratyalcin.com.tr',
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=UTF-8',
        'Content-Transfer-Encoding: 8bit',
    ]);
    $encodedSubject = '=?UTF-8?B?' . base64_encode($subject) . '?=';
    $ok = @mail($to, $encodedSubject, $body, $headers);
    $status = $ok ? 'sent' : 'failed';
    $stmt = $db->prepare('INSERT INTO mail_logs (to_email, subject, body_text, kind, delivery_mode, status, created_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?)');
    $stmt->execute([$to, $subject, $body, $kind, 'cpanel_php_mail', $status, now_ms()]);
    return $ok;
}

function add_log(PDO $db, string $eventType, string $actor, string $target, string $details): void {
    $stmt = $db->prepare('INSERT INTO audit_logs (event_type, actor, target, details, created_at_ms) VALUES (?, ?, ?, ?, ?)');
    $stmt->execute([$eventType, $actor, $target, $details, now_ms()]);
}

function require_admin(PDO $db): void {
    $token = get_bearer_token();
    if ($token === null || $token === '') {
        respond(401, ['error' => 'Yetkisiz erişim.']);
    }
    $stmt = $db->prepare('SELECT token FROM admin_tokens WHERE token = ?');
    $stmt->execute([$token]);
    if (!$stmt->fetch()) {
        respond(401, ['error' => 'Oturum süresi dolmuş veya geçersiz.']);
    }
}

// ---------- Database Init ----------

$dataDir = dirname(MYL_DB_PATH);
if (!is_dir($dataDir)) {
    @mkdir($dataDir, 0750, true);
}

$db = new PDO('sqlite:' . MYL_DB_PATH, null, null, [
    PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
    PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_ASSOC,
]);
$db->exec('PRAGMA journal_mode = WAL;');

$db->exec("
CREATE TABLE IF NOT EXISTS devices (
    device_id TEXT PRIMARY KEY,
    endpoint_id TEXT NOT NULL,
    relay_url TEXT,
    hostname TEXT NOT NULL,
    alias TEXT,
    os TEXT NOT NULL DEFAULT 'windows',
    app_version TEXT NOT NULL DEFAULT '0.1.0',
    banned INTEGER NOT NULL DEFAULT 0,
    ban_reason TEXT,
    active_in INTEGER NOT NULL DEFAULT 0,
    active_out INTEGER NOT NULL DEFAULT 0,
    first_seen_ms INTEGER NOT NULL,
    last_seen_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS aliases (
    alias TEXT PRIMARY KEY,
    device_id TEXT NOT NULL,
    endpoint_id TEXT NOT NULL,
    email TEXT NOT NULL DEFAULT '',
    recovery_hash TEXT,
    recovery_count INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS recovery_otps (
    challenge_id TEXT PRIMARY KEY,
    alias TEXT NOT NULL,
    email TEXT NOT NULL,
    otp_hash TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    expires_at_ms INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS mail_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    to_email TEXT NOT NULL,
    subject TEXT NOT NULL,
    body_text TEXT NOT NULL,
    kind TEXT NOT NULL,
    delivery_mode TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    session_id TEXT PRIMARY KEY,
    caller_device_id TEXT NOT NULL,
    caller_alias TEXT,
    host_device_id TEXT NOT NULL,
    host_alias TEXT,
    transport TEXT NOT NULL DEFAULT 'p2p',
    status TEXT NOT NULL DEFAULT 'active',
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    duration_secs INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS audit_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    event_type TEXT NOT NULL,
    actor TEXT NOT NULL,
    target TEXT NOT NULL,
    details TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS admin_tokens (
    token TEXT PRIMARY KEY,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS terminate_queue (
    session_id TEXT PRIMARY KEY,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS recovery_attempts (
    alias TEXT PRIMARY KEY,
    failures INTEGER NOT NULL DEFAULT 0,
    locked_until_ms INTEGER NOT NULL DEFAULT 0
);
");

// ---------- Router ----------

$method = $_SERVER['REQUEST_METHOD'];
$route = trim((string) ($_GET['route'] ?? ''), '/');

// GET api/v1/health
if ($method === 'GET' && $route === 'v1/health') {
    respond(200, [
        'ok' => true,
        'service' => 'myl-desk-cpanel-php',
        'db_mode' => 'cpanel_sqlite',
        'mail_mode' => 'cpanel_php_mail',
        'uptime_secs' => 0,
    ]);
}

// GET api/v1/aliases/check
if ($method === 'GET' && $route === 'v1/aliases/check') {
    $name = trim((string) ($_GET['name'] ?? ''));
    $callerId = trim((string) ($_GET['device_id'] ?? ''));
    if ($name === '') {
        respond(200, [
            'normalized' => null,
            'valid' => false,
            'available' => false,
            'reason' => 'Bir isim yazın (ör. murat).',
        ]);
    }
    $norm = normalize_alias($name);
    if ($norm === null) {
        respond(200, [
            'normalized' => null,
            'valid' => false,
            'available' => false,
            'reason' => '3-32 karakter (a-z, 0-9, nokta, tire, alt tire).',
        ]);
    }
    $stmt = $db->prepare('SELECT device_id FROM aliases WHERE alias = ?');
    $stmt->execute([$norm]);
    $row = $stmt->fetch();
    if ($row) {
        $owned = ($callerId !== '' && $row['device_id'] === $callerId);
        respond(200, [
            'normalized' => $norm,
            'valid' => true,
            'available' => $owned,
            'reason' => $owned ? 'Bu isim zaten sizin cihazınıza ait.' : 'Bu isim alınmış.',
        ]);
    }
    respond(200, [
        'normalized' => $norm,
        'valid' => true,
        'available' => true,
        'reason' => 'Bu isim uygun!',
    ]);
}

// POST api/v1/aliases/claim
if ($method === 'POST' && $route === 'v1/aliases/claim') {
    $b = json_body();
    $norm = normalize_alias((string) ($b['alias'] ?? ''));
    if ($norm === null) {
        respond(400, ['error' => 'Geçersiz takma ad formatı.']);
    }
    $email = validate_email_addr((string) ($b['email'] ?? ''));
    if ($email === null) {
        respond(400, ['error' => 'Geçerli bir e-posta adresi girin.']);
    }
    $deviceId = normalize_device_id((string) ($b['device_id'] ?? ''));
    if ($deviceId === null) {
        respond(400, ['error' => 'Geçersiz 16 haneli cihaz ID.']);
    }
    $endpointId = trim((string) ($b['endpoint_id'] ?? ''));
    $relayUrl = isset($b['relay_url']) ? trim((string) $b['relay_url']) : null;
    if ($relayUrl === '') {
        $relayUrl = null;
    }

    $stmt = $db->prepare('SELECT banned FROM devices WHERE device_id = ?');
    $stmt->execute([$deviceId]);
    $dev = $stmt->fetch();
    if ($dev && (int) $dev['banned'] === 1) {
        respond(403, ['error' => 'Bu cihaz yönetici tarafından engellendi.']);
    }

    $stmt = $db->prepare('SELECT device_id FROM aliases WHERE alias = ?');
    $stmt->execute([$norm]);
    $existing = $stmt->fetch();
    if ($existing && $existing['device_id'] !== $deviceId) {
        respond(409, ['error' => 'Bu isim başka bir kullanıcı tarafından alınmış.']);
    }

    $recoveryKey = generate_recovery_key_64();
    $recoveryHash = password_hash($recoveryKey, PASSWORD_DEFAULT);
    $now = now_ms();

    $db->prepare('
        INSERT INTO devices (device_id, endpoint_id, relay_url, hostname, alias, os, app_version, banned, active_in, active_out, first_seen_ms, last_seen_ms)
        VALUES (?, ?, ?, ?, ?, ?, ?, 0, 0, 0, ?, ?)
        ON CONFLICT(device_id) DO UPDATE SET
            endpoint_id = excluded.endpoint_id,
            relay_url = COALESCE(excluded.relay_url, devices.relay_url),
            hostname = excluded.hostname,
            alias = excluded.alias,
            os = excluded.os,
            app_version = excluded.app_version,
            last_seen_ms = excluded.last_seen_ms
    ')->execute([
        $deviceId,
        $endpointId,
        $relayUrl,
        (string) ($b['hostname'] ?? 'MYL-PC'),
        $norm,
        (string) ($b['os'] ?? 'windows'),
        (string) ($b['app_version'] ?? '0.1.0'),
        $now,
        $now,
    ]);

    $db->prepare('
        INSERT INTO aliases (alias, device_id, endpoint_id, email, recovery_hash, recovery_count, created_at_ms, updated_at_ms)
        VALUES (?, ?, ?, ?, ?, 0, ?, ?)
        ON CONFLICT(alias) DO UPDATE SET
            device_id = excluded.device_id,
            endpoint_id = excluded.endpoint_id,
            email = excluded.email,
            recovery_hash = excluded.recovery_hash,
            updated_at_ms = excluded.updated_at_ms
    ')->execute([$norm, $deviceId, $endpointId, $email, $recoveryHash, $now, $now]);

    $formattedId = format_device_id($deviceId);
    $groupedKey = format_recovery_key($recoveryKey);
    $mailBody = "Merhaba,\n\nMYL AI DESK takma adınız başarıyla kaydedildi.\n\n"
        . "Takma Ad: {$norm}\n"
        . "16 Haneli ID: {$formattedId}\n"
        . "64 Haneli Kurtarma Anahtarı:\n{$groupedKey}\n\n"
        . "Format sonrası bu ismi geri almak için hem bu anahtar hem de e-postanıza gönderilecek 6 haneli doğrulama kodu gerekecektir.\n";
    $mailSent = send_utf8_mail($db, $email, "MYL AI DESK Kurtarma Anahtarınız ({$norm})", $mailBody, 'recovery_key');

    add_log($db, 'alias_claimed', $deviceId, $norm, "Takma ad kaydedildi ve kurtarma maili tetiklendi ({$email}).");

    respond(200, [
        'alias' => $norm,
        'email' => $email,
        'recovery_key' => $recoveryKey,
        'claimed_at_ms' => $now,
        'mail_delivery_mode' => 'cpanel_php_mail',
        'mail_sent' => $mailSent,
    ]);
}

// POST api/v1/aliases/recover/request
if ($method === 'POST' && $route === 'v1/aliases/recover/request') {
    $b = json_body();
    $norm = normalize_alias((string) ($b['alias'] ?? ''));
    $email = validate_email_addr((string) ($b['email'] ?? ''));
    $cleanKey = normalize_recovery_key((string) ($b['recovery_key'] ?? ''));
    if ($norm === null || $email === null || strlen($cleanKey) !== 64) {
        respond(400, ['error' => 'Takma ad, e-posta ve 64 haneli kurtarma anahtarını eksiksiz girin.']);
    }

    $now = now_ms();
    $st = $db->prepare('SELECT failures, locked_until_ms FROM recovery_attempts WHERE alias = ?');
    $st->execute([$norm]);
    $lim = $st->fetch();
    if ($lim && (int) $lim['locked_until_ms'] > $now) {
        respond(429, ['error' => 'Çok fazla hatalı kurtarma denemesi. 60 sn bekleyin.']);
    }

    $st = $db->prepare('SELECT alias, device_id, email, recovery_hash FROM aliases WHERE alias = ?');
    $st->execute([$norm]);
    $existing = $st->fetch();
    if (!$existing) {
        respond(404, ['error' => 'Bu takma ad veritabanında bulunamadı.']);
    }

    $emailOk = $existing['email'] !== '' && strcasecmp($existing['email'], $email) === 0;
    $keyOk = is_string($existing['recovery_hash']) && password_verify($cleanKey, $existing['recovery_hash']);
    if (!$emailOk || !$keyOk) {
        $fails = ($lim ? (int) $lim['failures'] : 0) + 1;
        $lockedUntil = $fails >= 5 ? $now + 60000 : 0;
        if ($fails >= 5) {
            $fails = 0;
        }
        $db->prepare('
            INSERT INTO recovery_attempts (alias, failures, locked_until_ms) VALUES (?, ?, ?)
            ON CONFLICT(alias) DO UPDATE SET failures = excluded.failures, locked_until_ms = excluded.locked_until_ms
        ')->execute([$norm, $fails, $lockedUntil]);
        add_log($db, 'recovery_failed', $email, $norm, 'E-posta veya 64 haneli kurtarma anahtarı eşleşmedi.');
        respond(401, ['error' => 'E-posta adresi veya 64 haneli kurtarma anahtarı eşleşmiyor!']);
    }

    $db->prepare('DELETE FROM recovery_attempts WHERE alias = ?')->execute([$norm]);
    $otp = generate_otp_6();
    $otpHash = password_hash($otp, PASSWORD_DEFAULT);
    $challengeId = bin2hex(random_bytes(24));

    $db->prepare('
        INSERT INTO recovery_otps (challenge_id, alias, email, otp_hash, attempts, expires_at_ms, used, created_at_ms)
        VALUES (?, ?, ?, ?, 0, ?, 0, ?)
    ')->execute([$challengeId, $norm, $existing['email'], $otpHash, $now + MYL_OTP_TTL_MS, $now]);

    $body = "Merhaba,\n\n{$norm} takma adınızı yeni cihaza aktarmak için 6 haneli doğrulama kodunuz:\n\n    {$otp}\n\nBu kod 10 dakika geçerlidir.\n";
    send_utf8_mail($db, $existing['email'], "MYL AI DESK Doğrulama Kodu: {$otp}", $body, 'otp');
    add_log($db, 'recovery_otp_sent', $existing['email'], $norm, '6 haneli doğrulama kodu e-postaya gönderildi.');

    respond(200, [
        'challenge_id' => $challengeId,
        'masked_email' => mask_email_addr($existing['email']),
        'expires_in_secs' => (int) (MYL_OTP_TTL_MS / 1000),
        'delivery_mode' => 'cpanel_php_mail',
    ]);
}

// POST api/v1/aliases/recover/confirm
if ($method === 'POST' && $route === 'v1/aliases/recover/confirm') {
    $b = json_body();
    $challengeId = trim((string) ($b['challenge_id'] ?? ''));
    $code = trim((string) ($b['otp_code'] ?? ''));
    if (strlen($code) !== 6 || !ctype_digit($code)) {
        respond(400, ['error' => 'Doğrulama kodu 6 haneli rakam olmalıdır.']);
    }

    $st = $db->prepare('SELECT * FROM recovery_otps WHERE challenge_id = ?');
    $st->execute([$challengeId]);
    $otpRec = $st->fetch();
    if (!$otpRec) {
        respond(404, ['error' => 'Doğrulama oturumu bulunamadı.']);
    }
    if ((int) $otpRec['used'] === 1) {
        respond(400, ['error' => 'Bu doğrulama kodu zaten kullanıldı.']);
    }
    if (now_ms() > (int) $otpRec['expires_at_ms']) {
        respond(400, ['error' => 'Doğrulama kodunun süresi doldu.']);
    }
    if ((int) $otpRec['attempts'] >= MYL_OTP_MAX_ATTEMPTS) {
        respond(429, ['error' => 'Çok fazla hatalı kod denemesi. Yeniden kod isteyin.']);
    }
    if (!password_verify($code, (string) $otpRec['otp_hash'])) {
        $db->prepare('UPDATE recovery_otps SET attempts = attempts + 1 WHERE challenge_id = ?')->execute([$challengeId]);
        add_log($db, 'recovery_otp_failed', $otpRec['email'], $otpRec['alias'], 'Hatalı 6 haneli OTP kodu girildi.');
        respond(401, ['error' => '6 haneli doğrulama kodu hatalı!']);
    }

    $st = $db->prepare('SELECT * FROM aliases WHERE alias = ?');
    $st->execute([$otpRec['alias']]);
    $existing = $st->fetch();
    if (!$existing) {
        respond(404, ['error' => 'Takma ad artık mevcut değil.']);
    }

    $db->prepare('UPDATE recovery_otps SET used = 1 WHERE challenge_id = ?')->execute([$challengeId]);
    $restoreOriginal = !empty($b['restore_original_device_id']);
    $newDevId = normalize_device_id((string) ($b['new_device_id'] ?? ''));
    $restoredId = ($restoreOriginal || $newDevId === null) ? $existing['device_id'] : $newDevId;
    $newEid = trim((string) ($b['new_endpoint_id'] ?? $existing['endpoint_id']));
    $now = now_ms();

    $db->prepare('UPDATE aliases SET device_id = ?, endpoint_id = ?, recovery_count = recovery_count + 1, updated_at_ms = ? WHERE alias = ?')
        ->execute([$restoredId, $newEid, $now, $existing['alias']]);
    add_log($db, 'alias_recovered', $restoredId, $existing['alias'], '64 haneli anahtar + e-posta + 6 haneli OTP ile isim aktarıldı.');

    respond(200, [
        'alias' => $existing['alias'],
        'restored_device_id' => $restoredId,
        'recovered_at_ms' => $now,
    ]);
}

// GET api/v1/resolve/{target}
if ($method === 'GET' && str_starts_with($route, 'v1/resolve/')) {
    $rawTarget = urldecode(substr($route, strlen('v1/resolve/')));
    $now = now_ms();

    $id = normalize_device_id($rawTarget);
    if ($id !== null) {
        $st = $db->prepare('SELECT * FROM devices WHERE device_id = ?');
        $st->execute([$id]);
        $dev = $st->fetch();
        if ($dev) {
            respond(200, [
                'device_id' => $dev['device_id'],
                'alias' => $dev['alias'],
                'endpoint_id' => $dev['endpoint_id'],
                'relay_url' => $dev['relay_url'] ?? null,
                'hostname' => $dev['hostname'],
                'online' => ($now - (int) $dev['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS,
                'banned' => ((int) $dev['banned']) === 1,
            ]);
        }
    }

    $norm = normalize_alias($rawTarget);
    if ($norm !== null) {
        $st = $db->prepare('SELECT * FROM aliases WHERE alias = ?');
        $st->execute([$norm]);
        $al = $st->fetch();
        if ($al) {
            $st2 = $db->prepare('SELECT * FROM devices WHERE device_id = ?');
            $st2->execute([$al['device_id']]);
            $dev = $st2->fetch();
            respond(200, [
                'device_id' => $al['device_id'],
                'alias' => $al['alias'],
                'endpoint_id' => $dev ? $dev['endpoint_id'] : $al['endpoint_id'],
                'relay_url' => $dev ? ($dev['relay_url'] ?? null) : null,
                'hostname' => $dev ? $dev['hostname'] : '',
                'online' => $dev ? (($now - (int) $dev['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS) : false,
                'banned' => $dev ? (((int) $dev['banned']) === 1) : false,
            ]);
        }
    }

    respond(404, ['error' => 'Cihaz bulunamadı.']);
}

// POST api/v1/heartbeat
if ($method === 'POST' && $route === 'v1/heartbeat') {
    $b = json_body();
    $deviceId = normalize_device_id((string) ($b['device_id'] ?? ''));
    if ($deviceId === null) {
        respond(400, ['error' => 'Geçersiz device_id.']);
    }
    $endpointId = trim((string) ($b['endpoint_id'] ?? ''));
    $relayUrl = isset($b['relay_url']) ? trim((string) $b['relay_url']) : null;
    if ($relayUrl === '') {
        $relayUrl = null;
    }
    $hostname = (string) ($b['hostname'] ?? 'MYL-PC');
    $alias = isset($b['alias']) && trim((string) $b['alias']) !== '' ? trim((string) $b['alias']) : null;
    $os = (string) ($b['os'] ?? 'windows');
    $appVersion = (string) ($b['app_version'] ?? '0.1.0');
    $activeIn = (int) ($b['active_in'] ?? 0);
    $activeOut = (int) ($b['active_out'] ?? 0);
    $now = now_ms();

    $db->prepare('
        INSERT INTO devices (device_id, endpoint_id, relay_url, hostname, alias, os, app_version, banned, active_in, active_out, first_seen_ms, last_seen_ms)
        VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?)
        ON CONFLICT(device_id) DO UPDATE SET
            endpoint_id = excluded.endpoint_id,
            relay_url = COALESCE(excluded.relay_url, devices.relay_url),
            hostname = excluded.hostname,
            alias = COALESCE(excluded.alias, devices.alias),
            os = excluded.os,
            app_version = excluded.app_version,
            active_in = excluded.active_in,
            active_out = excluded.active_out,
            last_seen_ms = excluded.last_seen_ms
    ')->execute([$deviceId, $endpointId, $relayUrl, $hostname, $alias, $os, $appVersion, $activeIn, $activeOut, $now, $now]);

    // Also keep alias endpoint updated when device uses P2P/offline alias.
    if ($alias !== null) {
        $normAlias = normalize_alias($alias);
        if ($normAlias !== null) {
            $st = $db->prepare('SELECT device_id FROM aliases WHERE alias = ?');
            $st->execute([$normAlias]);
            $row = $st->fetch();
            if (!$row) {
                $db->prepare('INSERT INTO aliases (alias, device_id, endpoint_id, email, recovery_hash, recovery_count, created_at_ms, updated_at_ms) VALUES (?, ?, ?, "", NULL, 0, ?, ?)')
                    ->execute([$normAlias, $deviceId, $endpointId, $now, $now]);
            } elseif ($row['device_id'] === $deviceId) {
                $db->prepare('UPDATE aliases SET endpoint_id = ?, updated_at_ms = ? WHERE alias = ?')
                    ->execute([$endpointId, $now, $normAlias]);
            }
        }
    }

    $st = $db->prepare('SELECT banned, ban_reason FROM devices WHERE device_id = ?');
    $st->execute([$deviceId]);
    $dev = $st->fetch();

    $terminate = [];
    $activeIds = is_array($b['active_session_ids'] ?? null) ? $b['active_session_ids'] : [];
    foreach ($activeIds as $sid) {
        $sidStr = (string) $sid;
        $q = $db->prepare('SELECT session_id FROM terminate_queue WHERE session_id = ?');
        $q->execute([$sidStr]);
        if ($q->fetch()) {
            $terminate[] = $sidStr;
            $db->prepare('DELETE FROM terminate_queue WHERE session_id = ?')->execute([$sidStr]);
        }
    }

    respond(200, [
        'banned' => $dev ? (((int) $dev['banned']) === 1) : false,
        'ban_reason' => $dev['ban_reason'] ?? null,
        'terminate_sessions' => $terminate,
    ]);
}

// POST api/v1/sessions/event
if ($method === 'POST' && $route === 'v1/sessions/event') {
    $b = json_body();
    $sid = (string) ($b['session_id'] ?? '');
    $ev = (string) ($b['event'] ?? '');
    $now = now_ms();
    if ($ev === 'started') {
        $db->prepare('
            INSERT INTO sessions (session_id, caller_device_id, caller_alias, host_device_id, host_alias, transport, status, started_at_ms, ended_at_ms, duration_secs)
            VALUES (?, ?, ?, ?, ?, ?, "active", ?, NULL, 0)
            ON CONFLICT(session_id) DO UPDATE SET status = "active", started_at_ms = excluded.started_at_ms
        ')->execute([
            $sid,
            (string) ($b['caller_device_id'] ?? ''),
            $b['caller_alias'] ?? null,
            (string) ($b['host_device_id'] ?? ''),
            $b['host_alias'] ?? null,
            (string) ($b['transport'] ?? 'p2p'),
            $now,
        ]);
    } else {
        $db->prepare('UPDATE sessions SET status = "ended", ended_at_ms = ?, duration_secs = ? WHERE session_id = ?')
            ->execute([$now, (int) ($b['duration_secs'] ?? 0), $sid]);
    }
    respond(200, ['ok' => true]);
}

// ---------- Admin Endpoints ----------

if ($method === 'POST' && $route === 'admin/login') {
    $b = json_body();
    if (!hash_equals(MYL_ADMIN_PASSWORD, (string) ($b['password'] ?? ''))) {
        respond(401, ['error' => 'Yönetici şifresi hatalı.']);
    }
    $token = bin2hex(random_bytes(24));
    $db->prepare('INSERT INTO admin_tokens (token, created_at_ms) VALUES (?, ?)')->execute([$token, now_ms()]);
    add_log($db, 'admin_login', 'admin', 'panel', 'Geliştirici admin paneline giriş yapıldı.');
    respond(200, [
        'token' => $token,
        'db_mode' => 'cpanel_sqlite',
        'mail_mode' => 'cpanel_php_mail',
    ]);
}

if (str_starts_with($route, 'admin/')) {
    require_admin($db);
    $now = now_ms();

    if ($method === 'GET' && $route === 'admin/overview') {
        $devices = $db->query('SELECT * FROM devices ORDER BY last_seen_ms DESC')->fetchAll();
        $sessions = $db->query('SELECT * FROM sessions ORDER BY started_at_ms DESC LIMIT 500')->fetchAll();
        $totalAliases = (int) $db->query('SELECT COUNT(*) FROM aliases')->fetchColumn();
        $totalMails = (int) $db->query('SELECT COUNT(*) FROM mail_logs')->fetchColumn();
        $recentLogs = $db->query('SELECT * FROM audit_logs ORDER BY id DESC LIMIT 12')->fetchAll();

        $onlineDevices = 0;
        $bannedDevices = 0;
        $osMap = [];
        foreach ($devices as $d) {
            if (($now - (int) $d['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS) {
                $onlineDevices++;
            }
            if ((int) $d['banned'] === 1) {
                $bannedDevices++;
            }
            $os = (string) ($d['os'] ?: 'windows');
            $osMap[$os] = ($osMap[$os] ?? 0) + 1;
        }

        $activeSessions = 0;
        $endedCount = 0;
        $durSum = 0;
        $trMap = [];
        $currentHour = intdiv($now, 3600000);
        $hourCounts = array_fill(0, 24, 0);

        foreach ($sessions as $s) {
            if ($s['status'] === 'active') {
                $activeSessions++;
            } else {
                $endedCount++;
                $durSum += (int) $s['duration_secs'];
            }
            $tr = (string) ($s['transport'] ?: 'p2p');
            $trMap[$tr] = ($trMap[$tr] ?? 0) + 1;
            $h = intdiv((int) $s['started_at_ms'], 3600000);
            $diff = $currentHour - $h;
            if ($diff >= 0 && $diff < 24) {
                $hourCounts[23 - $diff]++;
            }
        }

        $hourly = [];
        for ($i = 0; $i < 24; $i++) {
            $hod = ($currentHour - (23 - $i)) % 24;
            $hourly[] = ['hour_label' => sprintf('%02d:00', $hod), 'count' => $hourCounts[$i]];
        }
        $osBreak = [];
        foreach ($osMap as $k => $v) {
            $osBreak[] = ['label' => $k, 'count' => $v];
        }
        $trBreak = [];
        foreach ($trMap as $k => $v) {
            $trBreak[] = ['label' => $k, 'count' => $v];
        }

        respond(200, [
            'db_mode' => 'cpanel_sqlite',
            'mail_mode' => 'cpanel_php_mail',
            'online_devices' => $onlineDevices,
            'total_devices' => count($devices),
            'banned_devices' => $bannedDevices,
            'active_sessions' => $activeSessions,
            'total_sessions' => count($sessions),
            'total_aliases' => $totalAliases,
            'total_mails' => $totalMails,
            'avg_session_secs' => $endedCount > 0 ? intdiv($durSum, $endedCount) : 0,
            'hourly_sessions' => $hourly,
            'os_breakdown' => $osBreak,
            'transport_breakdown' => $trBreak,
            'recent_logs' => array_map(static fn ($r) => [
                'id' => (int) $r['id'],
                'event_type' => $r['event_type'],
                'actor' => $r['actor'],
                'target' => $r['target'],
                'details' => $r['details'],
                'created_at_ms' => (int) $r['created_at_ms'],
            ], $recentLogs),
        ]);
    }

    if ($method === 'GET' && $route === 'admin/devices') {
        $rows = $db->query('SELECT * FROM devices ORDER BY last_seen_ms DESC')->fetchAll();
        $out = array_map(static fn ($d) => [
            'device_id' => $d['device_id'],
            'endpoint_id' => $d['endpoint_id'],
            'hostname' => $d['hostname'],
            'alias' => $d['alias'],
            'os' => $d['os'],
            'app_version' => $d['app_version'],
            'banned' => ((int) $d['banned']) === 1,
            'ban_reason' => $d['ban_reason'],
            'active_in' => (int) $d['active_in'],
            'active_out' => (int) $d['active_out'],
            'first_seen_ms' => (int) $d['first_seen_ms'],
            'last_seen_ms' => (int) $d['last_seen_ms'],
            'online' => ($now - (int) $d['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS,
        ], $rows);
        respond(200, $out);
    }

    if ($method === 'POST' && preg_match('#^admin/devices/([^/]+)/ban$#', $route, $m)) {
        $b = json_body();
        $reason = (string) ($b['reason'] ?? 'Yönetici kararı');
        $db->prepare('UPDATE devices SET banned = 1, ban_reason = ? WHERE device_id = ?')->execute([$reason, urldecode($m[1])]);
        add_log($db, 'device_banned', 'admin', urldecode($m[1]), $reason);
        respond(200, ['ok' => true]);
    }

    if ($method === 'POST' && preg_match('#^admin/devices/([^/]+)/unban$#', $route, $m)) {
        $db->prepare('UPDATE devices SET banned = 0, ban_reason = NULL WHERE device_id = ?')->execute([urldecode($m[1])]);
        add_log($db, 'device_unbanned', 'admin', urldecode($m[1]), 'Cihaz engeli kaldırıldı.');
        respond(200, ['ok' => true]);
    }

    if ($method === 'GET' && $route === 'admin/aliases') {
        $rows = $db->query('SELECT alias, device_id, endpoint_id, email, recovery_count, created_at_ms, updated_at_ms FROM aliases ORDER BY updated_at_ms DESC')->fetchAll();
        $out = array_map(static fn ($a) => [
            'alias' => $a['alias'],
            'device_id' => $a['device_id'],
            'endpoint_id' => $a['endpoint_id'],
            'email' => $a['email'],
            'recovery_count' => (int) $a['recovery_count'],
            'created_at_ms' => (int) $a['created_at_ms'],
            'updated_at_ms' => (int) $a['updated_at_ms'],
        ], $rows);
        respond(200, $out);
    }

    if ($method === 'DELETE' && preg_match('#^admin/aliases/(.+)$#', $route, $m)) {
        $alias = urldecode($m[1]);
        $db->prepare('DELETE FROM aliases WHERE alias = ?')->execute([$alias]);
        add_log($db, 'alias_deleted', 'admin', $alias, 'Takma ad serbest bırakıldı.');
        respond(200, ['ok' => true]);
    }

    if ($method === 'GET' && $route === 'admin/sessions') {
        $rows = $db->query('SELECT * FROM sessions ORDER BY started_at_ms DESC LIMIT 200')->fetchAll();
        $out = array_map(static fn ($s) => [
            'session_id' => $s['session_id'],
            'caller_device_id' => $s['caller_device_id'],
            'caller_alias' => $s['caller_alias'],
            'host_device_id' => $s['host_device_id'],
            'host_alias' => $s['host_alias'],
            'transport' => $s['transport'],
            'status' => $s['status'],
            'started_at_ms' => (int) $s['started_at_ms'],
            'ended_at_ms' => $s['ended_at_ms'] !== null ? (int) $s['ended_at_ms'] : null,
            'duration_secs' => (int) $s['duration_secs'],
        ], $rows);
        respond(200, $out);
    }

    if ($method === 'POST' && preg_match('#^admin/sessions/([^/]+)/terminate$#', $route, $m)) {
        $sid = urldecode($m[1]);
        $db->prepare('INSERT OR REPLACE INTO terminate_queue (session_id, created_at_ms) VALUES (?, ?)')->execute([$sid, $now]);
        $db->prepare('UPDATE sessions SET status = "terminated", ended_at_ms = ? WHERE session_id = ?')->execute([$now, $sid]);
        add_log($db, 'session_terminated', 'admin', $sid, 'Oturum yönetici tarafından sonlandırıldı.');
        respond(200, ['ok' => true]);
    }

    if ($method === 'GET' && $route === 'admin/logs') {
        $rows = $db->query('SELECT * FROM audit_logs ORDER BY id DESC LIMIT 200')->fetchAll();
        respond(200, array_map(static fn ($r) => [
            'id' => (int) $r['id'],
            'event_type' => $r['event_type'],
            'actor' => $r['actor'],
            'target' => $r['target'],
            'details' => $r['details'],
            'created_at_ms' => (int) $r['created_at_ms'],
        ], $rows));
    }

    if ($method === 'GET' && $route === 'admin/mails') {
        $rows = $db->query('SELECT * FROM mail_logs ORDER BY id DESC LIMIT 200')->fetchAll();
        respond(200, array_map(static fn ($r) => [
            'id' => (int) $r['id'],
            'to_email' => $r['to_email'],
            'subject' => $r['subject'],
            'body_text' => $r['body_text'],
            'kind' => $r['kind'],
            'delivery_mode' => $r['delivery_mode'],
            'status' => $r['status'],
            'created_at_ms' => (int) $r['created_at_ms'],
        ], $rows));
    }

    if ($method === 'GET' && $route === 'admin/schema') {
        respond(200, [
            'sql' => '-- cPanel SQLite otomatik oluşturuldu (data/mylaidesk.sqlite) --',
            'subdomain' => MYL_SUBDOMAIN_URL,
        ]);
    }
}

respond(404, ['error' => 'Endpoint bulunamadı: ' . $route]);
