<?php
// MYL AI DESK — cPanel PHP 8 + Supabase / SQLite Yapılandırması
// Güvenlik: Bu dosyaya dışarıdan HTTP erişimi .htaccess ile engellenmiştir.

const MYL_DEFAULT_ADMIN_USER      = 'admin';
const MYL_DEFAULT_ADMIN_PASS      = 'admin';
const MYL_MAIL_FROM               = 'MYL AI DESK <noreply@muratyalcin.com.tr>';
const MYL_DB_PATH                 = __DIR__ . '/data/mylaidesk.sqlite';
const MYL_ONLINE_WINDOW_MS        = 75000;
const MYL_OTP_TTL_MS              = 600000; // 10 dk
const MYL_OTP_MAX_ATTEMPTS        = 5;
const MYL_SUBDOMAIN_URL           = 'https://muratyalcin.com.tr/mylaidesk';

// Canlı Supabase Projesi (eu-central-1 Frankfurt) — oluşturuldu ve şema yüklendi!
const MYL_SUPABASE_URL              = 'https://ntjgrmuuezjrlbmsmmuw.supabase.co';
// Supabase Dashboard -> Project Settings -> API Keys -> "service_role" (secret) anahtarını buraya yapıştırın.
// Boş bırakılırsa otomatik olarak cPanel SQLite (data/mylaidesk.sqlite) kullanılır.
const MYL_SUPABASE_SERVICE_ROLE_KEY = '';
