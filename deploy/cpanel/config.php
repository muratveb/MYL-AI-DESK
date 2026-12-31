<?php
// MYL AI DESK — cPanel PHP 8 + SQLite Yapılandırması
// Güvenlik: Bu dosyaya dışarıdan HTTP erişimi .htaccess ile engellenmiştir.

const MYL_ADMIN_PASSWORD   = 'myladmin2026';
const MYL_MAIL_FROM        = 'MYL AI DESK <noreply@muratyalcin.com.tr>';
const MYL_DB_PATH          = __DIR__ . '/data/mylaidesk.sqlite';
const MYL_ONLINE_WINDOW_MS = 75000;
const MYL_OTP_TTL_MS       = 600000; // 10 dk
const MYL_OTP_MAX_ATTEMPTS = 5;
const MYL_SUBDOMAIN_URL    = 'https://muratyalcin.com.tr/mylaidesk';
