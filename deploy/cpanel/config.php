<?php
// MYL AI DESK — cPanel PHP 8 + SQLite / Supabase Yapılandırması
// Güvenlik: Bu dosyaya dışarıdan HTTP erişimi .htaccess ile engellenmiştir.

const MYL_DEFAULT_ADMIN_USER      = 'admin';
const MYL_DEFAULT_ADMIN_PASS      = 'admin';
const MYL_MAIL_FROM               = 'MYL AI DESK <noreply@muratyalcin.com.tr>';
const MYL_DB_PATH                 = __DIR__ . '/data/mylaidesk.sqlite';
const MYL_ONLINE_WINDOW_MS        = 75000;
const MYL_OTP_TTL_MS              = 600000; // 10 dk
const MYL_OTP_MAX_ATTEMPTS        = 5;
const MYL_SUBDOMAIN_URL           = 'https://muratyalcin.com.tr/mylaidesk';

// Supabase PostgreSQL bağlantısı için (bağlandığında doldurulur)
const MYL_SUPABASE_URL              = '';
const MYL_SUPABASE_SERVICE_ROLE_KEY = '';
