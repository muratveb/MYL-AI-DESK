<?php
declare(strict_types=1);

require_once __DIR__ . '/config.php';
require_once __DIR__ . '/supabase.php';

// CORS headers
header('Access-Control-Allow-Origin: *');
header('Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS');
header('Access-Control-Allow-Headers: Content-Type, Authorization');
header('Content-Type: application/json; charset=utf-8');

if ($_SERVER['REQUEST_METHOD'] === 'OPTIONS') {
    http_response_code(204);
    exit;
}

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

function normalize_username(string $input): ?string {
    $s = strtolower(trim($input));
    if (strlen($s) < 3 || strlen($s) > 32) {
        return null;
    }
    if (!preg_match('/^[a-z0-9._-]+$/', $s)) {
        return null;
    }
    return $s;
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

function client_external_ip(): ?string {
    $candidates = [];
    if (!empty($_SERVER['HTTP_CF_CONNECTING_IP'])) {
        $candidates[] = trim((string) $_SERVER['HTTP_CF_CONNECTING_IP']);
    }
    if (!empty($_SERVER['HTTP_X_FORWARDED_FOR'])) {
        foreach (explode(',', (string) $_SERVER['HTTP_X_FORWARDED_FOR']) as $part) {
            $candidates[] = trim($part);
        }
    }
    if (!empty($_SERVER['HTTP_X_REAL_IP'])) {
        $candidates[] = trim((string) $_SERVER['HTTP_X_REAL_IP']);
    }
    if (!empty($_SERVER['REMOTE_ADDR'])) {
        $candidates[] = trim((string) $_SERVER['REMOTE_ADDR']);
    }
    foreach ($candidates as $ip) {
        if ($ip !== '' && filter_var($ip, FILTER_VALIDATE_IP) !== false) {
            return $ip;
        }
    }
    return null;
}

// ---------- Dual Backend (Supabase PostgREST or cPanel SQLite) ----------

$USE_SB = SupabaseStore::enabled();
$SB = $USE_SB ? new SupabaseStore(MYL_SUPABASE_URL, MYL_SUPABASE_SERVICE_ROLE_KEY) : null;
$DB = null;
$DB_MODE = $USE_SB ? 'supabase_postgres' : 'cpanel_sqlite';

if (!$USE_SB) {
    $dataDir = dirname(MYL_DB_PATH);
    if (!is_dir($dataDir)) {
        @mkdir($dataDir, 0750, true);
    }
    $DB = new PDO('sqlite:' . MYL_DB_PATH, null, null, [
        PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
        PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_ASSOC,
    ]);
    $DB->exec('PRAGMA journal_mode = WAL;');
    $DB->exec("
        CREATE TABLE IF NOT EXISTS devices (
            device_id TEXT PRIMARY KEY,
            endpoint_id TEXT NOT NULL,
            relay_url TEXT,
            internal_ip TEXT,
            external_ip TEXT,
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
        CREATE TABLE IF NOT EXISTS device_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            device_id TEXT NOT NULL,
            sender TEXT NOT NULL CHECK (sender IN ('admin', 'device')),
            sender_name TEXT NOT NULL DEFAULT '',
            body TEXT NOT NULL,
            read_by_device INTEGER NOT NULL DEFAULT 0,
            read_by_admin INTEGER NOT NULL DEFAULT 0,
            created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_device_messages_dev ON device_messages (device_id, id DESC);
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
        CREATE TABLE IF NOT EXISTS mail_outbox (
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
        CREATE TABLE IF NOT EXISTS admin_users (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            username TEXT UNIQUE NOT NULL,
            display_name TEXT NOT NULL DEFAULT '',
            email TEXT NOT NULL DEFAULT '',
            role TEXT NOT NULL DEFAULT 'admin',
            password_hash TEXT NOT NULL,
            active INTEGER NOT NULL DEFAULT 1,
            created_at_ms INTEGER NOT NULL,
            last_login_ms INTEGER
        );
        CREATE TABLE IF NOT EXISTS admin_tokens (
            token TEXT PRIMARY KEY,
            user_id INTEGER,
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

    // Migrate old SQLite mail_logs -> mail_outbox smoothly if present
    $hasOldMail = (int) $DB->query("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='mail_logs'")->fetchColumn();
    if ($hasOldMail > 0) {
        $newMailCount = (int) $DB->query('SELECT COUNT(*) FROM mail_outbox')->fetchColumn();
        if ($newMailCount === 0) {
            $DB->exec('INSERT INTO mail_outbox (to_email, subject, body_text, kind, delivery_mode, status, created_at_ms) SELECT to_email, subject, body_text, kind, delivery_mode, status, created_at_ms FROM mail_logs');
        }
    }

    // Migrate admin_tokens.user_id if needed
    $tokenCols = $DB->query('PRAGMA table_info(admin_tokens)')->fetchAll();
    $hasUserId = false;
    foreach ($tokenCols as $col) {
        if (($col['name'] ?? '') === 'user_id') {
            $hasUserId = true;
            break;
        }
    }
    if (!$hasUserId) {
        $DB->exec('ALTER TABLE admin_tokens ADD COLUMN user_id INTEGER');
    }

    // Migrate devices.internal_ip / devices.external_ip if upgrading an existing SQLite DB
    $devCols = $DB->query('PRAGMA table_info(devices)')->fetchAll();
    $devColNames = array_map(static fn ($c) => (string) ($c['name'] ?? ''), $devCols);
    if (!in_array('internal_ip', $devColNames, true)) {
        $DB->exec('ALTER TABLE devices ADD COLUMN internal_ip TEXT');
    }
    if (!in_array('external_ip', $devColNames, true)) {
        $DB->exec('ALTER TABLE devices ADD COLUMN external_ip TEXT');
    }

    // Seed default admin/admin
    $adminCount = (int) $DB->query('SELECT COUNT(*) FROM admin_users')->fetchColumn();
    if ($adminCount === 0) {
        $DB->prepare('
            INSERT INTO admin_users (username, display_name, email, role, password_hash, active, created_at_ms, last_login_ms)
            VALUES (?, ?, ?, ?, ?, 1, ?, NULL)
        ')->execute([
            MYL_DEFAULT_ADMIN_USER,
            'Sistem Yöneticisi',
            'admin@muratyalcin.com.tr',
            'superadmin',
            password_hash(MYL_DEFAULT_ADMIN_PASS, PASSWORD_DEFAULT),
            now_ms(),
        ]);
    }
}

// ---------- Repository Wrappers ----------

function db_get_device(string $deviceId): ?array {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        return $SB->selectOne('devices', 'device_id=eq.' . urlencode($deviceId));
    }
    $st = $DB->prepare('SELECT * FROM devices WHERE device_id = ?');
    $st->execute([$deviceId]);
    $r = $st->fetch();
    return $r ?: null;
}

function db_upsert_device(array $d): void {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        $existing = db_get_device($d['device_id']);
        $row = [
            'device_id' => $d['device_id'],
            'endpoint_id' => $d['endpoint_id'],
            'relay_url' => $d['relay_url'] ?? ($existing['relay_url'] ?? null),
            'internal_ip' => $d['internal_ip'] ?? ($existing['internal_ip'] ?? null),
            'external_ip' => $d['external_ip'] ?? ($existing['external_ip'] ?? null),
            'hostname' => $d['hostname'],
            'alias' => $d['alias'] ?? ($existing['alias'] ?? null),
            'os' => $d['os'],
            'app_version' => $d['app_version'],
            'banned' => $existing ? (bool) $existing['banned'] : false,
            'ban_reason' => $existing ? $existing['ban_reason'] : null,
            'active_in' => (int) $d['active_in'],
            'active_out' => (int) $d['active_out'],
            'first_seen_ms' => $existing ? (int) $existing['first_seen_ms'] : (int) $d['first_seen_ms'],
            'last_seen_ms' => (int) $d['last_seen_ms'],
        ];
        $SB->upsert('devices', $row, 'device_id');
        return;
    }
    $DB->prepare('
        INSERT INTO devices (device_id, endpoint_id, relay_url, internal_ip, external_ip, hostname, alias, os, app_version, banned, active_in, active_out, first_seen_ms, last_seen_ms)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?)
        ON CONFLICT(device_id) DO UPDATE SET
            endpoint_id = excluded.endpoint_id,
            relay_url = COALESCE(excluded.relay_url, devices.relay_url),
            internal_ip = COALESCE(excluded.internal_ip, devices.internal_ip),
            external_ip = COALESCE(excluded.external_ip, devices.external_ip),
            hostname = excluded.hostname,
            alias = COALESCE(excluded.alias, devices.alias),
            os = excluded.os,
            app_version = excluded.app_version,
            active_in = excluded.active_in,
            active_out = excluded.active_out,
            last_seen_ms = excluded.last_seen_ms
    ')->execute([
        $d['device_id'],
        $d['endpoint_id'],
        $d['relay_url'],
        $d['internal_ip'] ?? null,
        $d['external_ip'] ?? null,
        $d['hostname'],
        $d['alias'],
        $d['os'],
        $d['app_version'],
        (int) $d['active_in'],
        (int) $d['active_out'],
        (int) $d['first_seen_ms'],
        (int) $d['last_seen_ms'],
    ]);
}

function db_get_unread_admin_messages(string $deviceId): array {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        $rows = $SB->select(
            'device_messages',
            'device_id=eq.' . urlencode($deviceId) . '&sender=eq.admin&read_by_device=eq.false&order=id.asc&limit=20'
        );
    } else {
        $st = $DB->prepare("SELECT * FROM device_messages WHERE device_id = ? AND sender = 'admin' AND read_by_device = 0 ORDER BY id ASC LIMIT 20");
        $st->execute([$deviceId]);
        $rows = $st->fetchAll();
    }
    return array_map(static fn ($m) => [
        'id' => (int) $m['id'],
        'device_id' => (string) $m['device_id'],
        'sender' => (string) $m['sender'],
        'sender_name' => (string) $m['sender_name'],
        'body' => (string) $m['body'],
        'created_at_ms' => (int) $m['created_at_ms'],
    ], $rows);
}

function db_get_unread_counts_by_device(): array {
    global $USE_SB, $SB, $DB;
    $counts = [];
    if ($USE_SB) {
        $rows = $SB->select(
            'device_messages',
            'select=device_id&sender=eq.device&read_by_admin=eq.false&limit=1000'
        );
        foreach ($rows as $r) {
            $did = (string) ($r['device_id'] ?? '');
            if ($did !== '') {
                $counts[$did] = ($counts[$did] ?? 0) + 1;
            }
        }
    } else {
        $rows = $DB->query("SELECT device_id, COUNT(*) AS cnt FROM device_messages WHERE sender = 'device' AND read_by_admin = 0 GROUP BY device_id")->fetchAll();
        foreach ($rows as $r) {
            $counts[(string) $r['device_id']] = (int) $r['cnt'];
        }
    }
    return $counts;
}

function db_insert_device_message(string $deviceId, string $sender, string $senderName, string $body): array {
    global $USE_SB, $SB, $DB;
    $now = now_ms();
    $readByDevice = $sender === 'device';
    $readByAdmin = $sender === 'admin';
    if ($USE_SB) {
        $res = $SB->insert('device_messages', [
            'device_id' => $deviceId,
            'sender' => $sender,
            'sender_name' => $senderName,
            'body' => $body,
            'read_by_device' => $readByDevice,
            'read_by_admin' => $readByAdmin,
            'created_at_ms' => $now,
        ]);
        $row = is_array($res) && isset($res[0]) ? $res[0] : (is_array($res) ? $res : []);
        return [
            'id' => (int) ($row['id'] ?? $now),
            'device_id' => $deviceId,
            'sender' => $sender,
            'sender_name' => $senderName,
            'body' => $body,
            'read_by_device' => $readByDevice,
            'read_by_admin' => $readByAdmin,
            'created_at_ms' => (int) ($row['created_at_ms'] ?? $now),
        ];
    }
    $DB->prepare('
        INSERT INTO device_messages (device_id, sender, sender_name, body, read_by_device, read_by_admin, created_at_ms)
        VALUES (?, ?, ?, ?, ?, ?, ?)
    ')->execute([$deviceId, $sender, $senderName, $body, $readByDevice ? 1 : 0, $readByAdmin ? 1 : 0, $now]);
    $id = (int) $DB->lastInsertId();
    return [
        'id' => $id,
        'device_id' => $deviceId,
        'sender' => $sender,
        'sender_name' => $senderName,
        'body' => $body,
        'read_by_device' => $readByDevice,
        'read_by_admin' => $readByAdmin,
        'created_at_ms' => $now,
    ];
}

function db_list_devices(): array {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        return $SB->select('devices', 'order=last_seen_ms.desc&limit=500');
    }
    return $DB->query('SELECT * FROM devices ORDER BY last_seen_ms DESC')->fetchAll();
}

function db_get_alias(string $alias): ?array {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        return $SB->selectOne('aliases', 'alias=eq.' . urlencode($alias));
    }
    $st = $DB->prepare('SELECT * FROM aliases WHERE alias = ?');
    $st->execute([$alias]);
    $r = $st->fetch();
    return $r ?: null;
}

function db_upsert_alias(array $a): void {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        $SB->upsert('aliases', $a, 'alias');
        return;
    }
    $DB->prepare('
        INSERT INTO aliases (alias, device_id, endpoint_id, email, recovery_hash, recovery_count, created_at_ms, updated_at_ms)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(alias) DO UPDATE SET
            device_id = excluded.device_id,
            endpoint_id = excluded.endpoint_id,
            email = excluded.email,
            recovery_hash = excluded.recovery_hash,
            recovery_count = excluded.recovery_count,
            updated_at_ms = excluded.updated_at_ms
    ')->execute([
        $a['alias'],
        $a['device_id'],
        $a['endpoint_id'],
        $a['email'],
        $a['recovery_hash'],
        (int) $a['recovery_count'],
        (int) $a['created_at_ms'],
        (int) $a['updated_at_ms'],
    ]);
}

function db_add_log(string $eventType, string $actor, string $target, string $details): void {
    global $USE_SB, $SB, $DB;
    $now = now_ms();
    if ($USE_SB) {
        try {
            $SB->insert('audit_logs', [
                'event_type' => $eventType,
                'actor' => $actor,
                'target' => $target,
                'details' => $details,
                'created_at_ms' => $now,
            ]);
        } catch (Throwable $e) {
            // Non-fatal
        }
        return;
    }
    $DB->prepare('INSERT INTO audit_logs (event_type, actor, target, details, created_at_ms) VALUES (?, ?, ?, ?, ?)')
        ->execute([$eventType, $actor, $target, $details, $now]);
}

function send_utf8_mail(string $to, string $subject, string $body, string $kind): bool {
    global $USE_SB, $SB, $DB;
    $headers = implode("\r\n", [
        'From: ' . MYL_MAIL_FROM,
        'Reply-To: noreply@muratyalcin.com.tr',
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=UTF-8',
        'Content-Transfer-Encoding: 8bit',
    ]);
    $encodedSubject = '=?UTF-8?B?' . base64_encode($subject) . '?=';
    $ok = function_exists('mail') ? @mail($to, $encodedSubject, $body, $headers) : false;
    $status = $ok ? 'sent' : 'failed';
    $now = now_ms();
    if ($USE_SB) {
        try {
            $SB->insert('mail_outbox', [
                'to_email' => $to,
                'subject' => $subject,
                'body_text' => $body,
                'kind' => $kind,
                'delivery_mode' => 'cpanel_php_mail',
                'status' => $status,
                'created_at_ms' => $now,
            ]);
        } catch (Throwable $e) {
        }
    } else {
        $DB->prepare('INSERT INTO mail_outbox (to_email, subject, body_text, kind, delivery_mode, status, created_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?)')
            ->execute([$to, $subject, $body, $kind, 'cpanel_php_mail', $status, $now]);
    }
    return $ok;
}

function db_get_admin_by_username(string $username): ?array {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        return $SB->selectOne('admin_users', 'username=eq.' . urlencode($username));
    }
    $st = $DB->prepare('SELECT * FROM admin_users WHERE username = ? LIMIT 1');
    $st->execute([$username]);
    $r = $st->fetch();
    return $r ?: null;
}

function db_get_admin_by_id(int $id): ?array {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        return $SB->selectOne('admin_users', 'id=eq.' . $id);
    }
    $st = $DB->prepare('SELECT * FROM admin_users WHERE id = ? LIMIT 1');
    $st->execute([$id]);
    $r = $st->fetch();
    return $r ?: null;
}

function db_list_admins(): array {
    global $USE_SB, $SB, $DB;
    if ($USE_SB) {
        return $SB->select('admin_users', 'select=id,username,display_name,email,role,active,created_at_ms,last_login_ms&order=id.asc');
    }
    return $DB->query('SELECT id, username, display_name, email, role, active, created_at_ms, last_login_ms FROM admin_users ORDER BY id ASC')->fetchAll();
}

function db_count_active_superadmins(): int {
    $count = 0;
    foreach (db_list_admins() as $u) {
        if ($u['role'] === 'superadmin' && (bool) $u['active']) {
            $count++;
        }
    }
    return $count;
}

function require_admin(): array {
    global $USE_SB, $SB, $DB;
    $token = get_bearer_token();
    if ($token === null || $token === '') {
        respond(401, ['error' => 'Yetkisiz erişim.']);
    }
    if ($USE_SB) {
        $tok = $SB->selectOne('admin_tokens', 'token=eq.' . urlencode($token));
        if (!$tok || !isset($tok['user_id'])) {
            respond(401, ['error' => 'Oturum süresi dolmuş veya geçersiz.']);
        }
        $user = db_get_admin_by_id((int) $tok['user_id']);
        if (!$user || !(bool) $user['active']) {
            respond(401, ['error' => 'Kullanıcı pasif veya oturum geçersiz.']);
        }
        return $user;
    }
    $st = $DB->prepare('
        SELECT u.id, u.username, u.display_name, u.email, u.role, u.active
        FROM admin_tokens t
        JOIN admin_users u ON u.id = t.user_id
        WHERE t.token = ? AND u.active = 1
    ');
    $st->execute([$token]);
    $user = $st->fetch();
    if (!$user) {
        respond(401, ['error' => 'Oturum süresi dolmuş veya geçersiz.']);
    }
    return $user;
}

// ---------- Router ----------

$method = $_SERVER['REQUEST_METHOD'];
$route = trim((string) ($_GET['route'] ?? ''), '/');

try {
    // GET api/v1/health
    if ($method === 'GET' && $route === 'v1/health') {
        respond(200, [
            'ok' => true,
            'service' => 'myl-desk-cpanel-php',
            'db_mode' => $DB_MODE,
            'mail_mode' => 'cpanel_php_mail',
            'supabase_project' => MYL_SUPABASE_URL,
            'uptime_secs' => 0,
        ]);
    }

    // GET api/v1/aliases/check
    if ($method === 'GET' && $route === 'v1/aliases/check') {
        $name = trim((string) ($_GET['name'] ?? ''));
        $callerId = trim((string) ($_GET['device_id'] ?? ''));
        if ($name === '') {
            respond(200, ['normalized' => null, 'valid' => false, 'available' => false, 'reason' => 'Bir isim yazın (ör. murat).']);
        }
        $norm = normalize_alias($name);
        if ($norm === null) {
            respond(200, ['normalized' => null, 'valid' => false, 'available' => false, 'reason' => '3-32 karakter (a-z, 0-9, nokta, tire, alt tire).']);
        }
        $row = db_get_alias($norm);
        if ($row) {
            $owned = ($callerId !== '' && $row['device_id'] === $callerId);
            respond(200, [
                'normalized' => $norm,
                'valid' => true,
                'available' => $owned,
                'reason' => $owned ? 'Bu isim zaten sizin cihazınıza ait.' : 'Bu isim alınmış.',
            ]);
        }
        respond(200, ['normalized' => $norm, 'valid' => true, 'available' => true, 'reason' => 'Bu isim uygun!']);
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
        $relayUrl = isset($b['relay_url']) && trim((string) $b['relay_url']) !== '' ? trim((string) $b['relay_url']) : null;

        $dev = db_get_device($deviceId);
        if ($dev && (bool) $dev['banned']) {
            respond(403, ['error' => 'Bu cihaz yönetici tarafından engellendi.']);
        }
        $existing = db_get_alias($norm);
        if ($existing && $existing['device_id'] !== $deviceId) {
            respond(409, ['error' => 'Bu isim başka bir kullanıcı tarafından alınmış.']);
        }

        $recoveryKey = generate_recovery_key_64();
        $recoveryHash = password_hash($recoveryKey, PASSWORD_DEFAULT);
        $now = now_ms();

        db_upsert_device([
            'device_id' => $deviceId,
            'endpoint_id' => $endpointId,
            'relay_url' => $relayUrl,
            'hostname' => (string) ($b['hostname'] ?? 'MYL-PC'),
            'alias' => $norm,
            'os' => (string) ($b['os'] ?? 'windows'),
            'app_version' => (string) ($b['app_version'] ?? '0.1.0'),
            'active_in' => 0,
            'active_out' => 0,
            'first_seen_ms' => $now,
            'last_seen_ms' => $now,
        ]);

        db_upsert_alias([
            'alias' => $norm,
            'device_id' => $deviceId,
            'endpoint_id' => $endpointId,
            'email' => $email,
            'recovery_hash' => $recoveryHash,
            'recovery_count' => $existing ? (int) $existing['recovery_count'] : 0,
            'created_at_ms' => $existing ? (int) $existing['created_at_ms'] : $now,
            'updated_at_ms' => $now,
        ]);

        $formattedId = format_device_id($deviceId);
        $groupedKey = format_recovery_key($recoveryKey);
        $mailBody = "Merhaba,\n\nMYL AI DESK takma adınız başarıyla kaydedildi.\n\n"
            . "Takma Ad: {$norm}\n16 Haneli ID: {$formattedId}\n64 Haneli Kurtarma Anahtarı:\n{$groupedKey}\n\n"
            . "Format sonrası bu ismi geri almak için hem bu anahtar hem de e-postanıza gönderilecek 6 haneli doğrulama kodu gerekecektir.\n";
        $mailSent = send_utf8_mail($email, "MYL AI DESK Kurtarma Anahtarınız ({$norm})", $mailBody, 'recovery_key');
        db_add_log('alias_claimed', $deviceId, $norm, "Takma ad kaydedildi ({$email}).");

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
        if ($USE_SB) {
            $lim = $SB->selectOne('recovery_attempts', 'alias=eq.' . urlencode($norm));
        } else {
            $st = $DB->prepare('SELECT failures, locked_until_ms FROM recovery_attempts WHERE alias = ?');
            $st->execute([$norm]);
            $lim = $st->fetch() ?: null;
        }
        if ($lim && (int) $lim['locked_until_ms'] > $now) {
            respond(429, ['error' => 'Çok fazla hatalı kurtarma denemesi. 60 sn bekleyin.']);
        }
        $existing = db_get_alias($norm);
        if (!$existing) {
            respond(404, ['error' => 'Bu takma ad veritabanında bulunamadı.']);
        }
        $emailOk = ($existing['email'] ?? '') !== '' && strcasecmp((string) $existing['email'], $email) === 0;
        $keyOk = is_string($existing['recovery_hash'] ?? null) && password_verify($cleanKey, $existing['recovery_hash']);
        if (!$emailOk || !$keyOk) {
            $fails = ($lim ? (int) $lim['failures'] : 0) + 1;
            $lockedUntil = $fails >= 5 ? $now + 60000 : 0;
            if ($fails >= 5) {
                $fails = 0;
            }
            if ($USE_SB) {
                $SB->upsert('recovery_attempts', ['alias' => $norm, 'failures' => $fails, 'locked_until_ms' => $lockedUntil], 'alias');
            } else {
                $DB->prepare('INSERT INTO recovery_attempts (alias, failures, locked_until_ms) VALUES (?, ?, ?) ON CONFLICT(alias) DO UPDATE SET failures=excluded.failures, locked_until_ms=excluded.locked_until_ms')
                    ->execute([$norm, $fails, $lockedUntil]);
            }
            db_add_log('recovery_failed', $email, $norm, 'E-posta veya 64 haneli kurtarma anahtarı eşleşmedi.');
            respond(401, ['error' => 'E-posta adresi veya 64 haneli kurtarma anahtarı eşleşmiyor!']);
        }

        if ($USE_SB) {
            $SB->delete('recovery_attempts', 'alias=eq.' . urlencode($norm));
        } else {
            $DB->prepare('DELETE FROM recovery_attempts WHERE alias = ?')->execute([$norm]);
        }

        $otp = generate_otp_6();
        $otpHash = password_hash($otp, PASSWORD_DEFAULT);
        $challengeId = bin2hex(random_bytes(24));
        $otpRow = [
            'challenge_id' => $challengeId,
            'alias' => $norm,
            'email' => $existing['email'],
            'otp_hash' => $otpHash,
            'attempts' => 0,
            'expires_at_ms' => $now + MYL_OTP_TTL_MS,
            'used' => $USE_SB ? false : 0,
            'created_at_ms' => $now,
        ];
        if ($USE_SB) {
            $SB->insert('recovery_otps', $otpRow);
        } else {
            $DB->prepare('INSERT INTO recovery_otps (challenge_id, alias, email, otp_hash, attempts, expires_at_ms, used, created_at_ms) VALUES (?, ?, ?, ?, 0, ?, 0, ?)')
                ->execute([$challengeId, $norm, $existing['email'], $otpHash, $now + MYL_OTP_TTL_MS, $now]);
        }

        $body = "Merhaba,\n\n{$norm} takma adınızı yeni cihaza aktarmak için 6 haneli doğrulama kodunuz:\n\n    {$otp}\n\nBu kod 10 dakika geçerlidir.\n";
        send_utf8_mail($existing['email'], "MYL AI DESK Doğrulama Kodu: {$otp}", $body, 'otp_code');
        db_add_log('recovery_otp_sent', $existing['email'], $norm, '6 haneli doğrulama kodu gönderildi.');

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
        if ($USE_SB) {
            $otpRec = $SB->selectOne('recovery_otps', 'challenge_id=eq.' . urlencode($challengeId));
        } else {
            $st = $DB->prepare('SELECT * FROM recovery_otps WHERE challenge_id = ?');
            $st->execute([$challengeId]);
            $otpRec = $st->fetch() ?: null;
        }
        if (!$otpRec) {
            respond(404, ['error' => 'Doğrulama oturumu bulunamadı.']);
        }
        if ((bool) $otpRec['used']) {
            respond(400, ['error' => 'Bu doğrulama kodu zaten kullanıldı.']);
        }
        if (now_ms() > (int) $otpRec['expires_at_ms']) {
            respond(400, ['error' => 'Doğrulama kodunun süresi doldu.']);
        }
        if ((int) $otpRec['attempts'] >= MYL_OTP_MAX_ATTEMPTS) {
            respond(429, ['error' => 'Çok fazla hatalı kod denemesi. Yeniden kod isteyin.']);
        }
        if (!password_verify($code, (string) $otpRec['otp_hash'])) {
            if ($USE_SB) {
                $SB->update('recovery_otps', 'challenge_id=eq.' . urlencode($challengeId), ['attempts' => (int) $otpRec['attempts'] + 1]);
            } else {
                $DB->prepare('UPDATE recovery_otps SET attempts = attempts + 1 WHERE challenge_id = ?')->execute([$challengeId]);
            }
            db_add_log('recovery_otp_failed', $otpRec['email'], $otpRec['alias'], 'Hatalı OTP kodu girildi.');
            respond(401, ['error' => '6 haneli doğrulama kodu hatalı!']);
        }
        $existing = db_get_alias($otpRec['alias']);
        if (!$existing) {
            respond(404, ['error' => 'Takma ad artık mevcut değil.']);
        }
        if ($USE_SB) {
            $SB->update('recovery_otps', 'challenge_id=eq.' . urlencode($challengeId), ['used' => true]);
        } else {
            $DB->prepare('UPDATE recovery_otps SET used = 1 WHERE challenge_id = ?')->execute([$challengeId]);
        }
        $restoreOriginal = !empty($b['restore_original_device_id']);
        $newDevId = normalize_device_id((string) ($b['new_device_id'] ?? ''));
        $restoredId = ($restoreOriginal || $newDevId === null) ? $existing['device_id'] : $newDevId;
        $newEid = trim((string) ($b['new_endpoint_id'] ?? $existing['endpoint_id']));
        $now = now_ms();

        db_upsert_alias([
            'alias' => $existing['alias'],
            'device_id' => $restoredId,
            'endpoint_id' => $newEid,
            'email' => $existing['email'],
            'recovery_hash' => $existing['recovery_hash'],
            'recovery_count' => (int) $existing['recovery_count'] + 1,
            'created_at_ms' => (int) $existing['created_at_ms'],
            'updated_at_ms' => $now,
        ]);
        db_add_log('alias_recovered', $restoredId, $existing['alias'], '64 haneli anahtar + e-posta + OTP ile isim aktarıldı.');
        respond(200, ['alias' => $existing['alias'], 'restored_device_id' => $restoredId, 'recovered_at_ms' => $now]);
    }

    // GET api/v1/resolve/{target}
    if ($method === 'GET' && str_starts_with($route, 'v1/resolve/')) {
        $rawTarget = urldecode(substr($route, strlen('v1/resolve/')));
        $now = now_ms();
        $id = normalize_device_id($rawTarget);
        if ($id !== null) {
            $dev = db_get_device($id);
            if ($dev) {
                respond(200, [
                    'device_id' => $dev['device_id'],
                    'alias' => $dev['alias'],
                    'endpoint_id' => $dev['endpoint_id'],
                    'relay_url' => $dev['relay_url'] ?? null,
                    'hostname' => $dev['hostname'],
                    'online' => ($now - (int) $dev['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS,
                    'banned' => (bool) $dev['banned'],
                ]);
            }
        }
        $norm = normalize_alias($rawTarget);
        if ($norm !== null) {
            $al = db_get_alias($norm);
            if ($al) {
                $dev = db_get_device($al['device_id']);
                respond(200, [
                    'device_id' => $al['device_id'],
                    'alias' => $al['alias'],
                    'endpoint_id' => $dev ? $dev['endpoint_id'] : $al['endpoint_id'],
                    'relay_url' => $dev ? ($dev['relay_url'] ?? null) : null,
                    'hostname' => $dev ? $dev['hostname'] : '',
                    'online' => $dev ? (($now - (int) $dev['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS) : false,
                    'banned' => $dev ? (bool) $dev['banned'] : false,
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
        $relayUrl = isset($b['relay_url']) && trim((string) $b['relay_url']) !== '' ? trim((string) $b['relay_url']) : null;
        $rawInternal = isset($b['internal_ip']) ? trim((string) $b['internal_ip']) : '';
        $internalIp = ($rawInternal !== '' && strlen($rawInternal) <= 64 && filter_var($rawInternal, FILTER_VALIDATE_IP) !== false) ? $rawInternal : null;
        $externalIp = client_external_ip();
        $alias = isset($b['alias']) && trim((string) $b['alias']) !== '' ? trim((string) $b['alias']) : null;
        $now = now_ms();

        db_upsert_device([
            'device_id' => $deviceId,
            'endpoint_id' => $endpointId,
            'relay_url' => $relayUrl,
            'internal_ip' => $internalIp,
            'external_ip' => $externalIp,
            'hostname' => (string) ($b['hostname'] ?? 'MYL-PC'),
            'alias' => $alias,
            'os' => (string) ($b['os'] ?? 'windows'),
            'app_version' => (string) ($b['app_version'] ?? '0.1.0'),
            'active_in' => (int) ($b['active_in'] ?? 0),
            'active_out' => (int) ($b['active_out'] ?? 0),
            'first_seen_ms' => $now,
            'last_seen_ms' => $now,
        ]);

        if ($alias !== null) {
            $normAlias = normalize_alias($alias);
            if ($normAlias !== null) {
                $row = db_get_alias($normAlias);
                if (!$row) {
                    db_upsert_alias([
                        'alias' => $normAlias,
                        'device_id' => $deviceId,
                        'endpoint_id' => $endpointId,
                        'email' => '',
                        'recovery_hash' => '',
                        'recovery_count' => 0,
                        'created_at_ms' => $now,
                        'updated_at_ms' => $now,
                    ]);
                } elseif ($row['device_id'] === $deviceId) {
                    db_upsert_alias([
                        'alias' => $normAlias,
                        'device_id' => $deviceId,
                        'endpoint_id' => $endpointId,
                        'email' => $row['email'] ?? '',
                        'recovery_hash' => $row['recovery_hash'] ?? '',
                        'recovery_count' => (int) ($row['recovery_count'] ?? 0),
                        'created_at_ms' => (int) ($row['created_at_ms'] ?? $now),
                        'updated_at_ms' => $now,
                    ]);
                }
            }
        }

        $dev = db_get_device($deviceId);
        $terminate = [];
        $activeIds = is_array($b['active_session_ids'] ?? null) ? $b['active_session_ids'] : [];
        foreach ($activeIds as $sid) {
            $sidStr = (string) $sid;
            if ($USE_SB) {
                $q = $SB->selectOne('terminate_queue', 'session_id=eq.' . urlencode($sidStr));
                if ($q) {
                    $terminate[] = $sidStr;
                    $SB->delete('terminate_queue', 'session_id=eq.' . urlencode($sidStr));
                }
            } else {
                $q = $DB->prepare('SELECT session_id FROM terminate_queue WHERE session_id = ?');
                $q->execute([$sidStr]);
                if ($q->fetch()) {
                    $terminate[] = $sidStr;
                    $DB->prepare('DELETE FROM terminate_queue WHERE session_id = ?')->execute([$sidStr]);
                }
            }
        }

        respond(200, [
            'banned' => $dev ? (bool) $dev['banned'] : false,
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
            $row = [
                'session_id' => $sid,
                'caller_device_id' => (string) ($b['caller_device_id'] ?? ''),
                'caller_alias' => $b['caller_alias'] ?? null,
                'host_device_id' => (string) ($b['host_device_id'] ?? ''),
                'host_alias' => $b['host_alias'] ?? null,
                'transport' => (string) ($b['transport'] ?? 'p2p'),
                'status' => 'active',
                'started_at_ms' => $now,
                'ended_at_ms' => null,
                'duration_secs' => 0,
            ];
            if ($USE_SB) {
                $SB->upsert('sessions', $row, 'session_id');
            } else {
                $DB->prepare('
                    INSERT INTO sessions (session_id, caller_device_id, caller_alias, host_device_id, host_alias, transport, status, started_at_ms, ended_at_ms, duration_secs)
                    VALUES (?, ?, ?, ?, ?, ?, "active", ?, NULL, 0)
                    ON CONFLICT(session_id) DO UPDATE SET status="active", started_at_ms=excluded.started_at_ms
                ')->execute([$sid, $row['caller_device_id'], $row['caller_alias'], $row['host_device_id'], $row['host_alias'], $row['transport'], $now]);
            }
        } else {
            if ($USE_SB) {
                $SB->update('sessions', 'session_id=eq.' . urlencode($sid), [
                    'status' => 'ended',
                    'ended_at_ms' => $now,
                    'duration_secs' => (int) ($b['duration_secs'] ?? 0),
                ]);
            } else {
                $DB->prepare('UPDATE sessions SET status = "ended", ended_at_ms = ?, duration_secs = ? WHERE session_id = ?')
                    ->execute([$now, (int) ($b['duration_secs'] ?? 0), $sid]);
            }
        }
        respond(200, ['ok' => true]);
    }

    // ---------- Bidirectional Admin <-> Device Messaging Endpoints ----------
    if ($method === 'POST' && $route === 'v1/messages/ack') {
        $b = json_body();
        $devId = normalize_device_id((string) ($b['device_id'] ?? ''));
        $upToId = (int) ($b['up_to_id'] ?? 0);
        if ($devId === null || $upToId <= 0) {
            respond(400, ['error' => 'Geçersiz parametreler.']);
        }
        if ($USE_SB) {
            $SB->update(
                'device_messages',
                'device_id=eq.' . urlencode($devId) . '&sender=eq.admin&id=lte.' . $upToId,
                ['read_by_device' => true]
            );
        } else {
            $DB->prepare("UPDATE device_messages SET read_by_device = 1 WHERE device_id = ? AND sender = 'admin' AND id <= ?")
                ->execute([$devId, $upToId]);
        }
        respond(200, ['ok' => true]);
    }

    if ($method === 'POST' && $route === 'v1/messages/reply') {
        $b = json_body();
        $devId = normalize_device_id((string) ($b['device_id'] ?? ''));
        $senderName = trim((string) ($b['sender_name'] ?? 'Kullanıcı'));
        $body = trim((string) ($b['body'] ?? ''));
        if ($devId === null) {
            respond(400, ['error' => 'Geçersiz device_id.']);
        }
        if ($body === '' || mb_strlen($body) > 2000) {
            respond(400, ['error' => 'Mesaj boş olamaz ve en fazla 2000 karakter olabilir.']);
        }
        $msg = db_insert_device_message($devId, 'device', mb_substr($senderName, 0, 80), $body);
        db_add_log('device_message_reply', $senderName, $devId, mb_substr($body, 0, 120));
        respond(200, [
            'id' => $msg['id'],
            'device_id' => $msg['device_id'],
            'sender' => $msg['sender'],
            'sender_name' => $msg['sender_name'],
            'body' => $msg['body'],
            'created_at_ms' => $msg['created_at_ms'],
        ]);
    }

    // POST api/v1/devices/status (batch live online/offline lookup for Hub recent/favorites cards)
    if ($method === 'POST' && $route === 'v1/devices/status') {
        $b = json_body();
        $targets = is_array($b['targets'] ?? null) ? array_slice($b['targets'], 0, 50) : [];
        $now = now_ms();
        $statuses = [];
        foreach ($targets as $rawTarget) {
            $t = trim((string) $rawTarget);
            if ($t === '') {
                continue;
            }
            $dev = null;
            $id = normalize_device_id($t);
            if ($id !== null) {
                $dev = db_get_device($id);
            } else {
                $norm = normalize_alias($t);
                if ($norm !== null) {
                    $al = db_get_alias($norm);
                    if ($al && !empty($al['device_id'])) {
                        $dev = db_get_device((string) $al['device_id']);
                    }
                }
            }
            $statuses[$t] = [
                'online' => $dev ? (($now - (int) $dev['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS) : false,
                'last_seen_ms' => $dev ? (int) $dev['last_seen_ms'] : null,
                'device_id' => $dev ? (string) $dev['device_id'] : null,
                'alias' => $dev ? ($dev['alias'] ?? null) : null,
            ];
        }
        respond(200, ['statuses' => $statuses]);
    }

    // GET api/v1/update/latest (checks local data/latest.json first, then cached GitHub Releases)
    if ($method === 'GET' && $route === 'v1/update/latest') {
        $localFile = __DIR__ . '/data/latest.json';
        if (is_file($localFile)) {
            $localData = json_decode((string) @file_get_contents($localFile), true);
            if (is_array($localData) && !empty($localData['version']) && !empty($localData['download_url'])) {
                respond(200, [
                    'version' => (string) $localData['version'],
                    'notes' => (string) ($localData['notes'] ?? ''),
                    'download_url' => (string) $localData['download_url'],
                    'published_at' => $localData['published_at'] ?? null,
                    'source' => 'server',
                ]);
            }
        }
        $cacheFile = __DIR__ . '/data/github_release_cache.json';
        if (is_file($cacheFile) && (time() - (int) @filemtime($cacheFile)) < 300) {
            $cached = json_decode((string) @file_get_contents($cacheFile), true);
            if (is_array($cached) && !empty($cached['version'])) {
                respond(200, $cached);
            }
        }
        $ch = curl_init('https://api.github.com/repos/muratveb/MYL-AI-DESK/releases/latest');
        if ($ch !== false) {
            curl_setopt_array($ch, [
                CURLOPT_RETURNTRANSFER => true,
                CURLOPT_TIMEOUT => 6,
                CURLOPT_HTTPHEADER => [
                    'Accept: application/vnd.github+json',
                    'User-Agent: MYL-AI-DESK-Server/0.2',
                ],
            ]);
            $raw = curl_exec($ch);
            $code = (int) curl_getinfo($ch, CURLINFO_HTTP_CODE);
            curl_close($ch);
            if ($code >= 200 && $code < 300 && is_string($raw)) {
                $rel = json_decode($raw, true);
                if (is_array($rel) && !empty($rel['tag_name'])) {
                    $dlUrl = null;
                    foreach (($rel['assets'] ?? []) as $asset) {
                        $aname = strtolower((string) ($asset['name'] ?? ''));
                        if (str_ends_with($aname, '.exe') && !empty($asset['browser_download_url'])) {
                            $dlUrl = (string) $asset['browser_download_url'];
                            break;
                        }
                    }
                    if ($dlUrl !== null) {
                        $payload = [
                            'version' => ltrim((string) $rel['tag_name'], 'vV'),
                            'notes' => (string) ($rel['body'] ?? ''),
                            'download_url' => $dlUrl,
                            'published_at' => $rel['published_at'] ?? null,
                            'source' => 'github',
                        ];
                        @mkdir(dirname($cacheFile), 0750, true);
                        @file_put_contents($cacheFile, json_encode($payload, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), LOCK_EX);
                        respond(200, $payload);
                    }
                }
            }
        }
        respond(404, ['error' => 'Yayınlanmış güncelleme bulunamadı.']);
    }

    // ---------- HTTPS-443 Relay Tunnel Endpoints (AnyDesk-style corporate firewall fallback) ----------
    if (str_starts_with($route, 'v1/tunnel/')) {
        $tunnelRoot = __DIR__ . '/data/tunnels';
        if (!is_dir($tunnelRoot)) {
            @mkdir($tunnelRoot, 0750, true);
        }
        $validTid = static function (string $tid): bool {
            return preg_match('/^[a-f0-9]{16,64}$/', $tid) === 1;
        };
        $pruneOldTunnels = static function (string $root): void {
            if (random_int(1, 50) !== 1) {
                return;
            }
            $cutoff = time() - 300;
            $items = @scandir($root);
            if (!is_array($items)) {
                return;
            }
            foreach ($items as $it) {
                if ($it === '.' || $it === '..') {
                    continue;
                }
                $full = $root . '/' . $it;
                $mt = @filemtime($full);
                if ($mt !== false && $mt < $cutoff) {
                    if (is_dir($full)) {
                        $sub = @scandir($full);
                        if (is_array($sub)) {
                            foreach ($sub as $sf) {
                                if ($sf !== '.' && $sf !== '..') {
                                    @unlink($full . '/' . $sf);
                                }
                            }
                        }
                        @rmdir($full);
                    } else {
                        @unlink($full);
                    }
                }
            }
        };
        $pruneOldTunnels($tunnelRoot);

        // 1. POST api/v1/tunnel/open
        if ($method === 'POST' && $route === 'v1/tunnel/open') {
            $b = json_body();
            $target = trim((string) ($b['target'] ?? ''));
            if ($target === '') {
                respond(400, ['error' => 'Hedef belirtilmedi.']);
            }
            $hostDev = null;
            $id = normalize_device_id($target);
            if ($id !== null) {
                $hostDev = db_get_device($id);
            } else {
                $norm = normalize_alias($target);
                if ($norm !== null) {
                    $al = db_get_alias($norm);
                    if ($al) {
                        $hostDev = db_get_device($al['device_id']);
                        if (!$hostDev) {
                            $hostDev = ['device_id' => $al['device_id'], 'alias' => $al['alias'], 'banned' => false];
                        }
                    }
                }
            }
            if (!$hostDev) {
                respond(404, ['error' => 'Hedef cihaz sunucuda kayıtlı değil veya çevrimdışı.']);
            }
            if ((bool) ($hostDev['banned'] ?? false)) {
                respond(403, ['error' => 'Bu cihaz yönetici tarafından engellenmiş.']);
            }

            $hostDeviceId = (string) $hostDev['device_id'];
            $tid = bin2hex(random_bytes(16));
            $dir = $tunnelRoot . '/' . $tid;
            @mkdir($dir, 0750, true);
            $now = now_ms();

            $meta = [
                'tunnel_id' => $tid,
                'status' => 'pending',
                'host_device_id' => $hostDeviceId,
                'caller_id' => (string) ($b['caller_id'] ?? ''),
                'caller_alias' => $b['caller_alias'] ?? null,
                'caller_hostname' => (string) ($b['caller_hostname'] ?? 'MYL-PC'),
                'created_at_ms' => $now,
                'updated_at_ms' => $now,
            ];
            file_put_contents($dir . '/meta.json', json_encode($meta, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), LOCK_EX);

            $inbox = [
                'tunnel_id' => $tid,
                'caller_id' => $meta['caller_id'],
                'caller_alias' => $meta['caller_alias'],
                'caller_hostname' => $meta['caller_hostname'],
                'auth' => $b['auth'] ?? ['kind' => 'interactive'],
                'created_at_ms' => $now,
            ];
            file_put_contents($tunnelRoot . '/inbox_' . $hostDeviceId . '.json', json_encode($inbox, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), LOCK_EX);
            respond(200, ['tunnel_id' => $tid, 'host_device_id' => $hostDeviceId]);
        }

        // 2. GET api/v1/tunnel/poll?device_id=...
        if ($method === 'GET' && $route === 'v1/tunnel/poll') {
            $devId = normalize_device_id((string) ($_GET['device_id'] ?? ''));
            if ($devId === null) {
                respond(400, ['error' => 'Geçersiz device_id.']);
            }
            $unreadMsgs = [];
            try {
                $unreadMsgs = db_get_unread_admin_messages($devId);
            } catch (Throwable $e) {
                $unreadMsgs = [];
            }
            $inboxFile = $tunnelRoot . '/inbox_' . $devId . '.json';
            if (!is_file($inboxFile)) {
                respond(200, ['pending' => null, 'unread_messages' => $unreadMsgs]);
            }
            $raw = @file_get_contents($inboxFile);
            $data = is_string($raw) ? json_decode($raw, true) : null;
            if (!is_array($data) || (now_ms() - (int) ($data['created_at_ms'] ?? 0)) > 65000) {
                @unlink($inboxFile);
                respond(200, ['pending' => null, 'unread_messages' => $unreadMsgs]);
            }
            // Claim & remove immediately so the host doesn't double-prompt.
            @unlink($inboxFile);
            respond(200, ['pending' => $data, 'unread_messages' => $unreadMsgs]);
        }

        // 3. POST api/v1/tunnel/respond
        if ($method === 'POST' && $route === 'v1/tunnel/respond') {
            $b = json_body();
            $tid = (string) ($b['tunnel_id'] ?? '');
            if (!$validTid($tid)) {
                respond(400, ['error' => 'Geçersiz tunnel_id.']);
            }
            $metaFile = $tunnelRoot . '/' . $tid . '/meta.json';
            if (!is_file($metaFile)) {
                respond(404, ['error' => 'Tünel bulunamadı.']);
            }
            $meta = json_decode((string) file_get_contents($metaFile), true) ?: [];
            $accepted = !empty($b['accepted']);
            $meta['status'] = $accepted ? 'active' : 'rejected';
            $meta['reason'] = $b['reason'] ?? null;
            $meta['host_id'] = (string) ($b['host_id'] ?? ($meta['host_device_id'] ?? ''));
            $meta['host_alias'] = $b['host_alias'] ?? null;
            $meta['host_hostname'] = (string) ($b['host_hostname'] ?? '');
            $meta['monitors'] = is_array($b['monitors'] ?? null) ? $b['monitors'] : [];
            $meta['permissions'] = is_array($b['permissions'] ?? null) ? $b['permissions'] : ['allow_input' => true, 'allow_clipboard' => true];
            $meta['updated_at_ms'] = now_ms();
            file_put_contents($metaFile, json_encode($meta, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), LOCK_EX);
            if (!empty($meta['host_device_id'])) {
                @unlink($tunnelRoot . '/inbox_' . $meta['host_device_id'] . '.json');
            }
            respond(200, ['ok' => true]);
        }

        // 4. GET api/v1/tunnel/status?id=...
        if ($method === 'GET' && $route === 'v1/tunnel/status') {
            $tid = (string) ($_GET['id'] ?? '');
            if (!$validTid($tid)) {
                respond(400, ['error' => 'Geçersiz tunnel_id.']);
            }
            $metaFile = $tunnelRoot . '/' . $tid . '/meta.json';
            if (!is_file($metaFile)) {
                respond(404, ['error' => 'Tünel bulunamadı.']);
            }
            echo (string) file_get_contents($metaFile);
            exit;
        }

        // 5. POST / GET api/v1/tunnel/frame
        if ($route === 'v1/tunnel/frame') {
            $tid = (string) ($_GET['id'] ?? '');
            if (!$validTid($tid)) {
                respond(400, ['error' => 'Geçersiz tunnel_id.']);
            }
            $dir = $tunnelRoot . '/' . $tid;
            $metaFile = $dir . '/meta.json';
            if (!is_file($metaFile)) {
                http_response_code(410);
                exit;
            }
            $meta = json_decode((string) file_get_contents($metaFile), true) ?: [];
            if (($meta['status'] ?? '') === 'closed' || ($meta['status'] ?? '') === 'rejected') {
                http_response_code(410);
                exit;
            }

            if ($method === 'POST') {
                $seq = (int) ($_GET['seq'] ?? 0);
                $w = (int) ($_GET['w'] ?? 0);
                $h = (int) ($_GET['h'] ?? 0);
                $jpg = file_get_contents('php://input');
                if ($jpg === false || strlen($jpg) === 0 || strlen($jpg) > 8 * 1024 * 1024) {
                    http_response_code(400);
                    exit;
                }
                $tmp = $dir . '/frame.jpg.tmp';
                file_put_contents($tmp, $jpg, LOCK_EX);
                @rename($tmp, $dir . '/frame.jpg');
                $fmeta = ['seq' => $seq, 'w' => $w, 'h' => $h, 'ts' => now_ms()];
                file_put_contents($dir . '/frame.json', json_encode($fmeta), LOCK_EX);
                http_response_code(204);
                exit;
            }

            if ($method === 'GET') {
                $after = (int) ($_GET['after'] ?? 0);
                $waitMs = max(0, min(2500, (int) ($_GET['wait'] ?? 0)));
                $fmetaFile = $dir . '/frame.json';
                $jpgFile = $dir . '/frame.jpg';
                $deadline = microtime(true) + ($waitMs / 1000.0);
                if ($waitMs > 0) {
                    @set_time_limit(15);
                }

                while (true) {
                    if (!is_file($metaFile)) {
                        http_response_code(410);
                        exit;
                    }
                    $curMeta = json_decode((string) @file_get_contents($metaFile), true);
                    if (is_array($curMeta) && (($curMeta['status'] ?? '') === 'closed' || ($curMeta['status'] ?? '') === 'rejected')) {
                        http_response_code(410);
                        exit;
                    }
                    if (is_file($fmetaFile) && is_file($jpgFile)) {
                        $fmeta = json_decode((string) @file_get_contents($fmetaFile), true);
                        if (is_array($fmeta) && (int) ($fmeta['seq'] ?? 0) > $after) {
                            $bytes = @file_get_contents($jpgFile);
                            if ($bytes !== false && $bytes !== '') {
                                header('Content-Type: image/jpeg');
                                header('Cache-Control: no-store');
                                header('X-Frame-Seq: ' . (int) $fmeta['seq']);
                                header('X-Frame-W: ' . (int) $fmeta['w']);
                                header('X-Frame-H: ' . (int) $fmeta['h']);
                                header('X-Frame-Ts: ' . (int) ($fmeta['ts'] ?? now_ms()));
                                echo $bytes;
                                exit;
                            }
                        }
                    }
                    if ($waitMs <= 0 || microtime(true) >= $deadline) {
                        http_response_code(204);
                        exit;
                    }
                    usleep(15000);
                    clearstatcache(true);
                }
            }
        }

        // 6. POST / GET api/v1/tunnel/events
        if ($route === 'v1/tunnel/events') {
            $tid = (string) ($_GET['id'] ?? '');
            if (!$validTid($tid)) {
                respond(400, ['error' => 'Geçersiz tunnel_id.']);
            }
            $dir = $tunnelRoot . '/' . $tid;
            $metaFile = $dir . '/meta.json';
            if (!is_file($metaFile)) {
                http_response_code(410);
                exit;
            }
            $meta = json_decode((string) file_get_contents($metaFile), true) ?: [];
            if (($meta['status'] ?? '') === 'closed' || ($meta['status'] ?? '') === 'rejected') {
                http_response_code(410);
                exit;
            }
            $evFile = $dir . '/events.jsonl';

            if ($method === 'POST') {
                $b = json_body();
                $events = is_array($b['events'] ?? null) ? $b['events'] : [];
                if (!empty($events)) {
                    $fp = fopen($evFile, 'c+');
                    if ($fp && flock($fp, LOCK_EX)) {
                        $seq = 0;
                        while (($line = fgets($fp)) !== false) {
                            $parsed = json_decode($line, true);
                            if (is_array($parsed) && isset($parsed['seq'])) {
                                $seq = max($seq, (int) $parsed['seq']);
                            }
                        }
                        $buf = '';
                        foreach ($events as $ev) {
                            $seq++;
                            $buf .= json_encode(['seq' => $seq, 'msg' => $ev], JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES) . "\n";
                        }
                        fseek($fp, 0, SEEK_END);
                        fwrite($fp, $buf);
                        fflush($fp);
                        flock($fp, LOCK_UN);
                    }
                    if ($fp) {
                        fclose($fp);
                    }
                    // Keep events.jsonl small
                    if (@filesize($evFile) > 512 * 1024) {
                        $lines = @file($evFile, FILE_IGNORE_NEW_LINES | FILE_SKIP_EMPTY_LINES);
                        if (is_array($lines) && count($lines) > 200) {
                            file_put_contents($evFile, implode("\n", array_slice($lines, -150)) . "\n", LOCK_EX);
                        }
                    }
                }
                respond(200, ['ok' => true]);
            }

            if ($method === 'GET') {
                $after = (int) ($_GET['after'] ?? 0);
                $waitMs = max(0, min(2500, (int) ($_GET['wait'] ?? 0)));
                $deadline = microtime(true) + ($waitMs / 1000.0);
                if ($waitMs > 0) {
                    @set_time_limit(15);
                }

                while (true) {
                    if (!is_file($metaFile)) {
                        http_response_code(410);
                        exit;
                    }
                    $curMeta = json_decode((string) @file_get_contents($metaFile), true);
                    if (is_array($curMeta) && (($curMeta['status'] ?? '') === 'closed' || ($curMeta['status'] ?? '') === 'rejected')) {
                        http_response_code(410);
                        exit;
                    }
                    if (is_file($evFile)) {
                        $lines = @file($evFile, FILE_IGNORE_NEW_LINES | FILE_SKIP_EMPTY_LINES) ?: [];
                        $maxSeq = $after;
                        $out = [];
                        foreach ($lines as $line) {
                            $row = json_decode($line, true);
                            if (is_array($row) && isset($row['seq'], $row['msg']) && (int) $row['seq'] > $after) {
                                $maxSeq = max($maxSeq, (int) $row['seq']);
                                $out[] = $row['msg'];
                            }
                        }
                        if (count($out) > 0) {
                            respond(200, ['seq' => $maxSeq, 'events' => $out]);
                        }
                    }
                    if ($waitMs <= 0 || microtime(true) >= $deadline) {
                        respond(200, ['seq' => $after, 'events' => []]);
                    }
                    usleep(15000);
                    clearstatcache(true);
                }
            }
        }

        // 7. POST api/v1/tunnel/close?id=...
        if ($method === 'POST' && $route === 'v1/tunnel/close') {
            $tid = (string) ($_GET['id'] ?? '');
            if (!$validTid($tid)) {
                respond(400, ['error' => 'Geçersiz tunnel_id.']);
            }
            $metaFile = $tunnelRoot . '/' . $tid . '/meta.json';
            if (is_file($metaFile)) {
                $b = json_body();
                $meta = json_decode((string) file_get_contents($metaFile), true) ?: [];
                $meta['status'] = 'closed';
                $meta['reason'] = (string) ($b['reason'] ?? 'Oturum kapatıldı.');
                $meta['updated_at_ms'] = now_ms();
                file_put_contents($metaFile, json_encode($meta, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), LOCK_EX);
                if (!empty($meta['host_device_id'])) {
                    @unlink($tunnelRoot . '/inbox_' . $meta['host_device_id'] . '.json');
                }
            }
            respond(200, ['ok' => true]);
        }
    }

    // ---------- Admin Auth ----------
    if ($method === 'POST' && $route === 'admin/login') {
        $b = json_body();
        $username = strtolower(trim((string) ($b['username'] ?? MYL_DEFAULT_ADMIN_USER)));
        if ($username === '') {
            $username = MYL_DEFAULT_ADMIN_USER;
        }
        $pass = (string) ($b['password'] ?? '');
        $user = db_get_admin_by_username($username);
        if (!$user || !(bool) $user['active'] || !password_verify($pass, (string) $user['password_hash'])) {
            respond(401, ['error' => 'Kullanıcı adı veya şifre hatalı.']);
        }
        $now = now_ms();
        $token = bin2hex(random_bytes(24));
        if ($USE_SB) {
            $SB->insert('admin_tokens', ['token' => $token, 'user_id' => (int) $user['id'], 'created_at_ms' => $now]);
            $SB->update('admin_users', 'id=eq.' . (int) $user['id'], ['last_login_ms' => $now]);
        } else {
            $DB->prepare('INSERT INTO admin_tokens (token, user_id, created_at_ms) VALUES (?, ?, ?)')->execute([$token, (int) $user['id'], $now]);
            $DB->prepare('UPDATE admin_users SET last_login_ms = ? WHERE id = ?')->execute([$now, (int) $user['id']]);
        }
        db_add_log('admin_login', $username, 'panel', 'Yönetici paneline giriş yapıldı.');
        respond(200, [
            'token' => $token,
            'user' => [
                'id' => (int) $user['id'],
                'username' => $user['username'],
                'display_name' => $user['display_name'],
                'email' => $user['email'],
                'role' => $user['role'],
            ],
            'db_mode' => $DB_MODE,
            'mail_mode' => 'cpanel_php_mail',
        ]);
    }

    // ---------- Protected Admin Endpoints ----------
    if (str_starts_with($route, 'admin/')) {
        $currentAdmin = require_admin();
        $currentAdminId = (int) $currentAdmin['id'];
        $currentAdminName = (string) $currentAdmin['username'];
        $now = now_ms();

        // Admin Users CRUD
        if ($method === 'GET' && $route === 'admin/users') {
            $rows = db_list_admins();
            respond(200, array_map(static fn ($u) => [
                'id' => (int) $u['id'],
                'username' => $u['username'],
                'display_name' => $u['display_name'],
                'email' => $u['email'],
                'role' => $u['role'],
                'active' => (bool) $u['active'],
                'created_at_ms' => (int) $u['created_at_ms'],
                'last_login_ms' => $u['last_login_ms'] !== null ? (int) $u['last_login_ms'] : null,
            ], $rows));
        }

        if ($method === 'POST' && $route === 'admin/users') {
            $b = json_body();
            $username = normalize_username((string) ($b['username'] ?? ''));
            if ($username === null) {
                respond(400, ['error' => 'Kullanıcı adı 3-32 karakter olmalı (a-z, 0-9, ., _, -).']);
            }
            $displayName = trim((string) ($b['display_name'] ?? ''));
            $email = trim((string) ($b['email'] ?? ''));
            $role = (string) ($b['role'] ?? 'admin');
            if (!in_array($role, ['superadmin', 'admin', 'viewer'], true)) {
                $role = 'admin';
            }
            $pw = (string) ($b['password'] ?? '');
            if (strlen($pw) < 4) {
                respond(400, ['error' => 'Şifre en az 4 karakter olmalıdır.']);
            }
            if (db_get_admin_by_username($username)) {
                respond(409, ['error' => 'Bu kullanıcı adı zaten kayıtlı.']);
            }
            $hash = password_hash($pw, PASSWORD_DEFAULT);
            if ($USE_SB) {
                $created = $SB->insert('admin_users', [
                    'username' => $username,
                    'display_name' => $displayName,
                    'email' => $email,
                    'role' => $role,
                    'password_hash' => $hash,
                    'active' => true,
                    'created_at_ms' => $now,
                    'last_login_ms' => null,
                ]);
                $newId = (int) ($created['id'] ?? 0);
            } else {
                $DB->prepare('INSERT INTO admin_users (username, display_name, email, role, password_hash, active, created_at_ms, last_login_ms) VALUES (?, ?, ?, ?, ?, 1, ?, NULL)')
                    ->execute([$username, $displayName, $email, $role, $hash, $now]);
                $newId = (int) $DB->lastInsertId();
            }
            db_add_log('admin_user_created', $currentAdminName, $username, "Yeni yönetici eklendi (rol: {$role}).");
            respond(200, [
                'id' => $newId,
                'username' => $username,
                'display_name' => $displayName,
                'email' => $email,
                'role' => $role,
                'active' => true,
                'created_at_ms' => $now,
                'last_login_ms' => null,
            ]);
        }

        if ($method === 'POST' && preg_match('#^admin/users/(\d+)/password$#', $route, $m)) {
            $targetId = (int) $m[1];
            $b = json_body();
            $newPw = (string) ($b['new_password'] ?? '');
            if (strlen($newPw) < 4) {
                respond(400, ['error' => 'Yeni şifre en az 4 karakter olmalıdır.']);
            }
            $row = db_get_admin_by_id($targetId);
            if (!$row) {
                respond(404, ['error' => 'Kullanıcı bulunamadı.']);
            }
            $hash = password_hash($newPw, PASSWORD_DEFAULT);
            if ($USE_SB) {
                $SB->update('admin_users', 'id=eq.' . $targetId, ['password_hash' => $hash]);
                if ($targetId !== $currentAdminId) {
                    $SB->delete('admin_tokens', 'user_id=eq.' . $targetId);
                }
            } else {
                $DB->prepare('UPDATE admin_users SET password_hash = ? WHERE id = ?')->execute([$hash, $targetId]);
                if ($targetId !== $currentAdminId) {
                    $DB->prepare('DELETE FROM admin_tokens WHERE user_id = ?')->execute([$targetId]);
                }
            }
            db_add_log('admin_password_updated', $currentAdminName, (string) $row['username'], 'Kullanıcı şifresi güncellendi.');
            respond(200, ['ok' => true]);
        }

        if ($method === 'POST' && preg_match('#^admin/users/(\d+)/update$#', $route, $m)) {
            $targetId = (int) $m[1];
            $b = json_body();
            $row = db_get_admin_by_id($targetId);
            if (!$row) {
                respond(404, ['error' => 'Kullanıcı bulunamadı.']);
            }
            $displayName = array_key_exists('display_name', $b) ? trim((string) $b['display_name']) : (string) $row['display_name'];
            $email = array_key_exists('email', $b) ? trim((string) $b['email']) : (string) $row['email'];
            $role = array_key_exists('role', $b) ? (string) $b['role'] : (string) $row['role'];
            if (!in_array($role, ['superadmin', 'admin', 'viewer'], true)) {
                $role = (string) $row['role'];
            }
            $active = array_key_exists('active', $b) ? (bool) $b['active'] : (bool) $row['active'];
            if ($row['role'] === 'superadmin' && (bool) $row['active'] && ($role !== 'superadmin' || !$active)) {
                if (db_count_active_superadmins() <= 1) {
                    respond(400, ['error' => 'Son aktif süper yönetici pasifleştirilemez veya rolü düşürülemez.']);
                }
            }
            if ($USE_SB) {
                $SB->update('admin_users', 'id=eq.' . $targetId, [
                    'display_name' => $displayName,
                    'email' => $email,
                    'role' => $role,
                    'active' => $active,
                ]);
                if (!$active) {
                    $SB->delete('admin_tokens', 'user_id=eq.' . $targetId);
                }
            } else {
                $DB->prepare('UPDATE admin_users SET display_name = ?, email = ?, role = ?, active = ? WHERE id = ?')
                    ->execute([$displayName, $email, $role, $active ? 1 : 0, $targetId]);
                if (!$active) {
                    $DB->prepare('DELETE FROM admin_tokens WHERE user_id = ?')->execute([$targetId]);
                }
            }
            db_add_log('admin_user_updated', $currentAdminName, (string) $row['username'], "Rol: {$role}, Durum: " . ($active ? 'aktif' : 'pasif'));
            respond(200, ['ok' => true]);
        }

        if ($method === 'DELETE' && preg_match('#^admin/users/(\d+)$#', $route, $m)) {
            $targetId = (int) $m[1];
            if ($targetId === $currentAdminId) {
                respond(400, ['error' => 'Kendi aktif oturum hesabınızı silemezsiniz.']);
            }
            $row = db_get_admin_by_id($targetId);
            if (!$row) {
                respond(404, ['error' => 'Kullanıcı bulunamadı.']);
            }
            if ($row['role'] === 'superadmin' && (bool) $row['active'] && db_count_active_superadmins() <= 1) {
                respond(400, ['error' => 'Son aktif süper yönetici silinemez.']);
            }
            if ($USE_SB) {
                $SB->delete('admin_tokens', 'user_id=eq.' . $targetId);
                $SB->delete('admin_users', 'id=eq.' . $targetId);
            } else {
                $DB->prepare('DELETE FROM admin_tokens WHERE user_id = ?')->execute([$targetId]);
                $DB->prepare('DELETE FROM admin_users WHERE id = ?')->execute([$targetId]);
            }
            db_add_log('admin_user_deleted', $currentAdminName, (string) $row['username'], 'Yönetici hesabı silindi.');
            respond(200, ['ok' => true]);
        }

        // Overview
        if ($method === 'GET' && $route === 'admin/overview') {
            $devices = db_list_devices();
            $sessions = $USE_SB ? $SB->select('sessions', 'order=started_at_ms.desc&limit=500') : $DB->query('SELECT * FROM sessions ORDER BY started_at_ms DESC LIMIT 500')->fetchAll();
            $aliases = $USE_SB ? $SB->select('aliases', 'select=alias') : $DB->query('SELECT alias FROM aliases')->fetchAll();
            $mails = $USE_SB ? $SB->select('mail_outbox', 'select=id') : $DB->query('SELECT id FROM mail_outbox')->fetchAll();
            $recentLogs = $USE_SB ? $SB->select('audit_logs', 'order=id.desc&limit=12') : $DB->query('SELECT * FROM audit_logs ORDER BY id DESC LIMIT 12')->fetchAll();

            $onlineDevices = 0;
            $bannedDevices = 0;
            $osMap = [];
            foreach ($devices as $d) {
                if (($now - (int) $d['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS) {
                    $onlineDevices++;
                }
                if ((bool) $d['banned']) {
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
                $diff = $currentHour - intdiv((int) $s['started_at_ms'], 3600000);
                if ($diff >= 0 && $diff < 24) {
                    $hourCounts[23 - $diff]++;
                }
            }
            $hourly = [];
            for ($i = 0; $i < 24; $i++) {
                $hourly[] = ['hour_label' => sprintf('%02d:00', ($currentHour - (23 - $i)) % 24), 'count' => $hourCounts[$i]];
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
                'db_mode' => $DB_MODE,
                'mail_mode' => 'cpanel_php_mail',
                'online_devices' => $onlineDevices,
                'total_devices' => count($devices),
                'banned_devices' => $bannedDevices,
                'active_sessions' => $activeSessions,
                'total_sessions' => count($sessions),
                'total_aliases' => count($aliases),
                'total_mails' => count($mails),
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
            $rows = db_list_devices();
            $unreadCounts = [];
            try {
                $unreadCounts = db_get_unread_counts_by_device();
            } catch (Throwable $e) {
                $unreadCounts = [];
            }
            respond(200, array_map(static fn ($d) => [
                'device_id' => $d['device_id'],
                'endpoint_id' => $d['endpoint_id'],
                'internal_ip' => $d['internal_ip'] ?? null,
                'external_ip' => $d['external_ip'] ?? null,
                'hostname' => $d['hostname'],
                'alias' => $d['alias'],
                'os' => $d['os'],
                'app_version' => $d['app_version'],
                'banned' => (bool) $d['banned'],
                'ban_reason' => $d['ban_reason'],
                'active_in' => (int) $d['active_in'],
                'active_out' => (int) $d['active_out'],
                'unread_messages_count' => (int) ($unreadCounts[(string) $d['device_id']] ?? 0),
                'first_seen_ms' => (int) $d['first_seen_ms'],
                'last_seen_ms' => (int) $d['last_seen_ms'],
                'online' => ($now - (int) $d['last_seen_ms']) <= MYL_ONLINE_WINDOW_MS,
            ], $rows));
        }

        if ($method === 'GET' && preg_match('#^admin/devices/([^/]+)/messages$#', $route, $m)) {
            $did = normalize_device_id(urldecode($m[1]));
            if ($did === null) {
                respond(400, ['error' => 'Geçersiz device_id.']);
            }
            if ($USE_SB) {
                $rows = $SB->select('device_messages', 'device_id=eq.' . urlencode($did) . '&order=id.desc&limit=100');
                $rows = array_reverse($rows);
                $SB->update('device_messages', 'device_id=eq.' . urlencode($did) . '&sender=eq.device&read_by_admin=eq.false', ['read_by_admin' => true]);
            } else {
                $st = $DB->prepare('SELECT * FROM device_messages WHERE device_id = ? ORDER BY id DESC LIMIT 100');
                $st->execute([$did]);
                $rows = array_reverse($st->fetchAll());
                $DB->prepare("UPDATE device_messages SET read_by_admin = 1 WHERE device_id = ? AND sender = 'device' AND read_by_admin = 0")
                    ->execute([$did]);
            }
            respond(200, array_map(static fn ($r) => [
                'id' => (int) $r['id'],
                'device_id' => (string) $r['device_id'],
                'sender' => (string) $r['sender'],
                'sender_name' => (string) $r['sender_name'],
                'body' => (string) $r['body'],
                'read_by_device' => (bool) $r['read_by_device'],
                'read_by_admin' => (bool) $r['read_by_admin'],
                'created_at_ms' => (int) $r['created_at_ms'],
            ], $rows));
        }

        if ($method === 'POST' && preg_match('#^admin/devices/([^/]+)/messages$#', $route, $m)) {
            $did = normalize_device_id(urldecode($m[1]));
            if ($did === null) {
                respond(400, ['error' => 'Geçersiz device_id.']);
            }
            $b = json_body();
            $body = trim((string) ($b['body'] ?? ''));
            if ($body === '' || mb_strlen($body) > 2000) {
                respond(400, ['error' => 'Mesaj boş olamaz ve en fazla 2000 karakter olabilir.']);
            }
            $msg = db_insert_device_message($did, 'admin', $currentAdminName, $body);
            db_add_log('admin_message_sent', $currentAdminName, $did, mb_substr($body, 0, 120));
            respond(201, $msg);
        }

        if ($method === 'POST' && preg_match('#^admin/devices/([^/]+)/ban$#', $route, $m)) {
            $b = json_body();
            $reason = (string) ($b['reason'] ?? 'Yönetici kararı');
            $did = urldecode($m[1]);
            if ($USE_SB) {
                $SB->update('devices', 'device_id=eq.' . urlencode($did), ['banned' => true, 'ban_reason' => $reason]);
            } else {
                $DB->prepare('UPDATE devices SET banned = 1, ban_reason = ? WHERE device_id = ?')->execute([$reason, $did]);
            }
            db_add_log('device_banned', $currentAdminName, $did, $reason);
            respond(200, ['ok' => true]);
        }

        if ($method === 'POST' && preg_match('#^admin/devices/([^/]+)/unban$#', $route, $m)) {
            $did = urldecode($m[1]);
            if ($USE_SB) {
                $SB->update('devices', 'device_id=eq.' . urlencode($did), ['banned' => false, 'ban_reason' => null]);
            } else {
                $DB->prepare('UPDATE devices SET banned = 0, ban_reason = NULL WHERE device_id = ?')->execute([$did]);
            }
            db_add_log('device_unbanned', $currentAdminName, $did, 'Cihaz engeli kaldırıldı.');
            respond(200, ['ok' => true]);
        }

        if ($method === 'GET' && $route === 'admin/aliases') {
            $rows = $USE_SB ? $SB->select('aliases', 'select=alias,device_id,endpoint_id,email,recovery_count,created_at_ms,updated_at_ms&order=updated_at_ms.desc') : $DB->query('SELECT alias, device_id, endpoint_id, email, recovery_count, created_at_ms, updated_at_ms FROM aliases ORDER BY updated_at_ms DESC')->fetchAll();
            respond(200, array_map(static fn ($a) => [
                'alias' => $a['alias'],
                'device_id' => $a['device_id'],
                'endpoint_id' => $a['endpoint_id'],
                'email' => $a['email'],
                'recovery_count' => (int) $a['recovery_count'],
                'created_at_ms' => (int) $a['created_at_ms'],
                'updated_at_ms' => (int) $a['updated_at_ms'],
            ], $rows));
        }

        if ($method === 'DELETE' && preg_match('#^admin/aliases/(.+)$#', $route, $m)) {
            $alias = urldecode($m[1]);
            if ($USE_SB) {
                $SB->delete('aliases', 'alias=eq.' . urlencode($alias));
            } else {
                $DB->prepare('DELETE FROM aliases WHERE alias = ?')->execute([$alias]);
            }
            db_add_log('alias_deleted', $currentAdminName, $alias, 'Takma ad serbest bırakıldı.');
            respond(200, ['ok' => true]);
        }

        if ($method === 'GET' && $route === 'admin/sessions') {
            $rows = $USE_SB ? $SB->select('sessions', 'order=started_at_ms.desc&limit=200') : $DB->query('SELECT * FROM sessions ORDER BY started_at_ms DESC LIMIT 200')->fetchAll();
            respond(200, array_map(static fn ($s) => [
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
            ], $rows));
        }

        if ($method === 'POST' && preg_match('#^admin/sessions/([^/]+)/terminate$#', $route, $m)) {
            $sid = urldecode($m[1]);
            if ($USE_SB) {
                $SB->upsert('terminate_queue', ['session_id' => $sid, 'created_at_ms' => $now], 'session_id');
                $SB->update('sessions', 'session_id=eq.' . urlencode($sid), ['status' => 'terminated', 'ended_at_ms' => $now]);
            } else {
                $DB->prepare('INSERT OR REPLACE INTO terminate_queue (session_id, created_at_ms) VALUES (?, ?)')->execute([$sid, $now]);
                $DB->prepare('UPDATE sessions SET status = "terminated", ended_at_ms = ? WHERE session_id = ?')->execute([$now, $sid]);
            }
            db_add_log('session_terminated', $currentAdminName, $sid, 'Oturum yönetici tarafından sonlandırıldı.');
            respond(200, ['ok' => true]);
        }

        if ($method === 'GET' && $route === 'admin/logs') {
            $rows = $USE_SB ? $SB->select('audit_logs', 'order=id.desc&limit=200') : $DB->query('SELECT * FROM audit_logs ORDER BY id DESC LIMIT 200')->fetchAll();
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
            $rows = $USE_SB ? $SB->select('mail_outbox', 'order=id.desc&limit=200') : $DB->query('SELECT * FROM mail_outbox ORDER BY id DESC LIMIT 200')->fetchAll();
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
                'sql' => "-- Supabase Projesi: " . MYL_SUPABASE_URL . "\n-- Durum: Tüm 10 tablo + RLS + indeksler + admin kullanıcısı OLUŞTURULDU.\n-- Aktifleştirmek için config.php içine MYL_SUPABASE_SERVICE_ROLE_KEY değerini yapıştırın.",
                'subdomain' => MYL_SUBDOMAIN_URL,
            ]);
        }
    }

    respond(404, ['error' => 'Endpoint bulunamadı: ' . $route]);
} catch (Throwable $e) {
    respond(500, ['error' => $e->getMessage()]);
}
