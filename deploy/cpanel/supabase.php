<?php
declare(strict_types=1);

/**
 * Minimal Supabase PostgREST client (uses PHP cURL, zero Composer dependencies).
 * Uses `service_role` key strictly server-side behind .htaccess.
 */
final class SupabaseStore {
    private string $baseUrl;
    private string $serviceKey;

    public function __construct(string $url, string $serviceKey) {
        $this->baseUrl = rtrim($url, '/') . '/rest/v1';
        $this->serviceKey = trim($serviceKey);
    }

    public static function enabled(): bool {
        return defined('MYL_SUPABASE_URL')
            && defined('MYL_SUPABASE_SERVICE_ROLE_KEY')
            && MYL_SUPABASE_URL !== ''
            && MYL_SUPABASE_SERVICE_ROLE_KEY !== ''
            && function_exists('curl_init');
    }

    public function request(string $method, string $path, ?array $body = null, array $extraHeaders = []): array {
        $url = $this->baseUrl . '/' . ltrim($path, '/');
        $ch = curl_init($url);
        if ($ch === false) {
            throw new RuntimeException('cURL başlatılamadı.');
        }

        $headers = array_merge([
            'apikey: ' . $this->serviceKey,
            'Authorization: Bearer ' . $this->serviceKey,
            'Content-Type: application/json',
            'Accept: application/json',
        ], $extraHeaders);

        curl_setopt_array($ch, [
            CURLOPT_CUSTOMREQUEST => $method,
            CURLOPT_RETURNTRANSFER => true,
            CURLOPT_TIMEOUT => 10,
            CURLOPT_HTTPHEADER => $headers,
        ]);

        if ($body !== null) {
            curl_setopt($ch, CURLOPT_POSTFIELDS, json_encode($body, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
        }

        $raw = curl_exec($ch);
        $status = (int) curl_getinfo($ch, CURLINFO_HTTP_CODE);
        $err = curl_error($ch);
        curl_close($ch);

        if ($raw === false) {
            throw new RuntimeException('Supabase bağlantı hatası: ' . $err);
        }

        $decoded = ($raw !== '' && $raw !== null) ? json_decode((string) $raw, true) : null;
        if ($status >= 400) {
            $msg = is_array($decoded) && isset($decoded['message']) ? (string) $decoded['message'] : ('HTTP ' . $status);
            throw new RuntimeException('Supabase hatası: ' . $msg);
        }

        return is_array($decoded) ? $decoded : [];
    }

    public function select(string $table, string $query = ''): array {
        $path = $query !== '' ? "{$table}?{$query}" : $table;
        return $this->request('GET', $path);
    }

    public function selectOne(string $table, string $query): ?array {
        $rows = $this->select($table, $query . '&limit=1');
        return $rows[0] ?? null;
    }

    public function insert(string $table, array $row): array {
        $rows = $this->request('POST', $table, $row, ['Prefer: return=representation']);
        return $rows[0] ?? $row;
    }

    public function upsert(string $table, array $row, string $onConflict): array {
        $rows = $this->request(
            'POST',
            "{$table}?on_conflict=" . urlencode($onConflict),
            $row,
            ['Prefer: resolution=merge-duplicates,return=representation']
        );
        return $rows[0] ?? $row;
    }

    public function update(string $table, string $query, array $patch): void {
        $this->request('PATCH', "{$table}?{$query}", $patch, ['Prefer: return=minimal']);
    }

    public function delete(string $table, string $query): void {
        $this->request('DELETE', "{$table}?{$query}", null, ['Prefer: return=minimal']);
    }
}
