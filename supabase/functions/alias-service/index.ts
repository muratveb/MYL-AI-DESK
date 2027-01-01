import "jsr:@supabase/functions-js/edge-runtime.d.ts";
import { createClient } from "npm:@supabase/supabase-js@2";

const SUPABASE_URL = Deno.env.get("SUPABASE_URL") ?? "";
const SERVICE_ROLE_KEY = Deno.env.get("SUPABASE_SERVICE_ROLE_KEY") ?? "";
const RESEND_API_KEY = (Deno.env.get("RESEND_API_KEY") ?? "").trim();
const MYL_MAIL_FROM = (Deno.env.get("MYL_MAIL_FROM") ?? "MYL AI DESK <onboarding@resend.dev>").trim();
const SMTP_HOST = (Deno.env.get("SMTP_HOST") ?? "").trim();
const SMTP_PORT = Number(Deno.env.get("SMTP_PORT") ?? "465");
const SMTP_USER = (Deno.env.get("SMTP_USER") ?? "").trim();
const SMTP_PASS = (Deno.env.get("SMTP_PASS") ?? "").trim();

const OTP_TTL_MS = 10 * 60 * 1000;
const OTP_MAX_ATTEMPTS = 5;

const CORS_HEADERS: Record<string, string> = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, Authorization, apikey, x-client-info",
};

const supabase = createClient(SUPABASE_URL, SERVICE_ROLE_KEY, {
  auth: { persistSession: false, autoRefreshToken: false },
});

function json(status: number, payload: unknown): Response {
  return new Response(JSON.stringify(payload), {
    status,
    headers: {
      ...CORS_HEADERS,
      "Content-Type": "application/json; charset=utf-8",
    },
  });
}

function nowMs(): number {
  return Date.now();
}

function normalizeAlias(input: string): string | null {
  const s = input.trim().toLowerCase();
  let local = s;
  if (s.includes("@")) {
    const parts = s.split("@");
    if (parts.length !== 2 || parts[1] !== "myldesk") return null;
    local = parts[0];
  }
  if (local.length < 3 || local.length > 32) return null;
  if (!/^[a-z0-9][a-z0-9._-]*[a-z0-9]$/.test(local)) return null;
  return `${local}@myldesk`;
}

function normalizeDeviceId(input: string): string | null {
  const clean = input.trim().replace(/[\s_-]+/g, "");
  if (clean.length === 16 && /^[1-9]\d{15}$/.test(clean)) return clean;
  return null;
}

function formatDeviceId(id: string): string {
  if (id.length !== 16) return id;
  return `${id.slice(0, 4)} ${id.slice(4, 8)} ${id.slice(8, 12)} ${id.slice(12, 16)}`;
}

function validateEmail(input: string): string | null {
  const s = input.trim().toLowerCase();
  if (s.length < 5 || s.length > 254) return null;
  if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(s)) return null;
  return s;
}

function maskEmail(email: string): string {
  const idx = email.indexOf("@");
  if (idx < 0) return "***";
  const local = email.slice(0, idx);
  const domain = email.slice(idx + 1);
  if (local.length <= 2) return `${local[0] ?? "*"}***@${domain}`;
  return `${local[0]}***${local[local.length - 1]}@${domain}`;
}

function normalizeRecoveryKey(input: string): string {
  return input.trim().replace(/[\s_-]+/g, "");
}

function formatRecoveryKey(raw: string): string {
  const clean = normalizeRecoveryKey(raw);
  return clean.match(/.{1,16}/g)?.join("-") ?? clean;
}

function generateRecoveryKey64(): string {
  const alphabet = "23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
  const bytes = new Uint8Array(64);
  crypto.getRandomValues(bytes);
  let out = "";
  for (let i = 0; i < 64; i++) {
    out += alphabet[bytes[i] % alphabet.length];
  }
  return out;
}

function generateOtp6(): string {
  const buf = new Uint32Array(1);
  crypto.getRandomValues(buf);
  return String(buf[0] % 1_000_000).padStart(6, "0");
}

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function hexToBytes(hex: string): Uint8Array {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function timingSafeEqualStr(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}

async function hashSecret(secret: string): Promise<string> {
  const enc = new TextEncoder();
  const salt = new Uint8Array(16);
  crypto.getRandomValues(salt);
  const key = await crypto.subtle.importKey("raw", enc.encode(secret), "PBKDF2", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits(
    { name: "PBKDF2", hash: "SHA-256", salt, iterations: 100_000 },
    key,
    256,
  );
  return `pbkdf2$${bytesToHex(salt)}$${bytesToHex(new Uint8Array(bits))}`;
}

async function verifySecret(secret: string, stored: string): Promise<boolean> {
  if (!stored.startsWith("pbkdf2$")) return false;
  const parts = stored.split("$");
  if (parts.length !== 3) return false;
  const salt = hexToBytes(parts[1]);
  const expectedHex = parts[2];
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey("raw", enc.encode(secret), "PBKDF2", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits(
    { name: "PBKDF2", hash: "SHA-256", salt, iterations: 100_000 },
    key,
    256,
  );
  return timingSafeEqualStr(bytesToHex(new Uint8Array(bits)), expectedHex);
}

interface MailResult {
  sent: boolean;
  deliveryMode: string;
  error?: string;
}

async function sendViaResend(to: string, subject: string, text: string, html: string): Promise<MailResult> {
  try {
    const resp = await fetch("https://api.resend.com/emails", {
      method: "POST",
      headers: {
        "Authorization": `Bearer ${RESEND_API_KEY}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        from: MYL_MAIL_FROM,
        to: [to],
        subject,
        text,
        html,
      }),
    });
    if (resp.ok) {
      return { sent: true, deliveryMode: "supabase_resend" };
    }
    const errText = await resp.text();
    return { sent: false, deliveryMode: "supabase_outbox", error: `Resend HTTP ${resp.status}: ${errText}` };
  } catch (e) {
    return { sent: false, deliveryMode: "supabase_outbox", error: String(e) };
  }
}

async function sendViaSmtp(to: string, subject: string, text: string, html: string): Promise<MailResult> {
  try {
    const nodemailer = await import("npm:nodemailer@^6");
    const transporter = nodemailer.default.createTransport({
      host: SMTP_HOST,
      port: SMTP_PORT,
      secure: SMTP_PORT === 465,
      auth: { user: SMTP_USER, pass: SMTP_PASS },
    });
    await transporter.sendMail({
      from: MYL_MAIL_FROM || SMTP_USER,
      to,
      subject,
      text,
      html,
    });
    return { sent: true, deliveryMode: "supabase_smtp" };
  } catch (e) {
    return { sent: false, deliveryMode: "supabase_outbox", error: String(e) };
  }
}

async function sendViaSupabaseAuthOtp(to: string, otpMeta: Record<string, unknown>): Promise<MailResult> {
  try {
    const resp = await fetch(`${SUPABASE_URL}/auth/v1/otp`, {
      method: "POST",
      headers: {
        "apikey": SERVICE_ROLE_KEY,
        "Authorization": `Bearer ${SERVICE_ROLE_KEY}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        email: to,
        create_user: true,
        data: otpMeta,
      }),
    });
    if (resp.ok) {
      return { sent: true, deliveryMode: "supabase_auth_email" };
    }
    const errText = await resp.text();
    return {
      sent: false,
      deliveryMode: "supabase_outbox",
      error: `Auth OTP HTTP ${resp.status}: ${errText.slice(0, 240)}`,
    };
  } catch (e) {
    return { sent: false, deliveryMode: "supabase_outbox", error: String(e) };
  }
}

async function verifySupabaseAuthOtp(email: string, token: string): Promise<boolean> {
  try {
    const resp = await fetch(`${SUPABASE_URL}/auth/v1/verify`, {
      method: "POST",
      headers: {
        "apikey": SERVICE_ROLE_KEY,
        "Authorization": `Bearer ${SERVICE_ROLE_KEY}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        email,
        token,
        type: "email",
      }),
    });
    return resp.ok;
  } catch {
    return false;
  }
}

async function deliverEmail(params: {
  to: string;
  subject: string;
  text: string;
  html: string;
  kind: string;
  otpMeta: Record<string, unknown>;
  triggerAuthFallback: boolean;
}): Promise<MailResult> {
  let result: MailResult = { sent: false, deliveryMode: "supabase_outbox" };

  if (RESEND_API_KEY !== "") {
    result = await sendViaResend(params.to, params.subject, params.text, params.html);
  } else if (SMTP_HOST !== "" && SMTP_USER !== "" && SMTP_PASS !== "") {
    result = await sendViaSmtp(params.to, params.subject, params.text, params.html);
  } else if (params.triggerAuthFallback) {
    result = await sendViaSupabaseAuthOtp(params.to, params.otpMeta);
  }

  // Always audit in mail_outbox (never fail request if outbox insert fails).
  try {
    await supabase.from("mail_outbox").insert({
      to_email: params.to,
      subject: params.subject,
      body_text: result.error ? `${params.text}\n\n[delivery_note] ${result.error}` : params.text,
      kind: params.kind,
      delivery_mode: result.deliveryMode,
      status: result.sent ? "sent" : "queued",
      created_at_ms: nowMs(),
    });
  } catch {
    // ignore
  }

  return result;
}

async function addAuditLog(eventType: string, actor: string, target: string, details: string) {
  try {
    await supabase.from("audit_logs").insert({
      event_type: eventType,
      actor,
      target,
      details,
      created_at_ms: nowMs(),
    });
  } catch {
    // ignore
  }
}

function escapeHtml(s: string): string {
  return s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function routePath(url: URL): string {
  const p = url.pathname.replace(/\/+$/, "");
  const marker = "/alias-service";
  const idx = p.indexOf(marker);
  return idx >= 0 ? p.slice(idx + marker.length) || "/" : p;
}

Deno.serve(async (req: Request) => {
  if (req.method === "OPTIONS") {
    return new Response(null, { status: 204, headers: CORS_HEADERS });
  }

  const url = new URL(req.url);
  const route = routePath(url);

  try {
    // GET /check?name=...&device_id=...
    if (req.method === "GET" && route === "/check") {
      const name = url.searchParams.get("name") ?? "";
      const deviceId = normalizeDeviceId(url.searchParams.get("device_id") ?? "") ?? "";
      const norm = normalizeAlias(name);
      if (!norm) {
        return json(200, {
          normalized: null,
          valid: false,
          available: false,
          reason: "3–32 karakter (a-z, 0-9, nokta, tire, alt tire) kullanın.",
        });
      }
      const { data: existing, error } = await supabase
        .from("aliases")
        .select("alias, device_id")
        .eq("alias", norm)
        .maybeSingle();
      if (error) {
        return json(500, { error: `Veritabanı hatası: ${error.message}` });
      }
      if (!existing || (deviceId && existing.device_id === deviceId)) {
        return json(200, {
          normalized: norm,
          valid: true,
          available: true,
          reason: null,
        });
      }
      return json(200, {
        normalized: norm,
        valid: true,
        available: false,
        reason: "Bu takma ad başka bir kullanıcı tarafından alınmış.",
      });
    }

    // GET /resolve?target=...
    if (req.method === "GET" && route === "/resolve") {
      const rawTarget = (url.searchParams.get("target") ?? "").trim();
      const alias = normalizeAlias(rawTarget);
      const devId = normalizeDeviceId(rawTarget);
      let targetDeviceId: string | null = devId;
      let resolvedAlias: string | null = alias;
      let fallbackEndpoint: string | null = null;

      if (alias) {
        const { data: al } = await supabase
          .from("aliases")
          .select("alias, device_id, endpoint_id")
          .eq("alias", alias)
          .maybeSingle();
        if (!al) return json(404, { error: "Takma ad bulunamadı." });
        targetDeviceId = al.device_id;
        resolvedAlias = al.alias;
        fallbackEndpoint = al.endpoint_id;
      }

      if (!targetDeviceId) {
        return json(400, { error: "Geçersiz hedef formatı." });
      }

      const { data: dev } = await supabase
        .from("devices")
        .select("device_id, alias, endpoint_id, relay_url, banned")
        .eq("device_id", targetDeviceId)
        .maybeSingle();

      if (!dev && !fallbackEndpoint) {
        return json(404, { error: "Hedef cihaz bulunamadı." });
      }
      return json(200, {
        device_id: dev?.device_id ?? targetDeviceId,
        alias: dev?.alias ?? resolvedAlias,
        endpoint_id: dev?.endpoint_id ?? fallbackEndpoint,
        relay_url: dev?.relay_url ?? null,
        banned: Boolean(dev?.banned ?? false),
      });
    }

    // POST /claim
    if (req.method === "POST" && route === "/claim") {
      const b = await req.json().catch(() => ({}));
      const norm = normalizeAlias(String(b.alias ?? ""));
      if (!norm) return json(400, { error: "Geçersiz takma ad formatı." });
      const email = validateEmail(String(b.email ?? ""));
      if (!email) return json(400, { error: "Geçerli bir e-posta adresi girin." });
      const deviceId = normalizeDeviceId(String(b.device_id ?? ""));
      if (!deviceId) return json(400, { error: "Geçersiz 16 haneli cihaz ID." });
      const endpointId = String(b.endpoint_id ?? "").trim();
      const hostname = String(b.hostname ?? "MYL-PC").trim() || "MYL-PC";
      const os = String(b.os ?? "windows").trim() || "windows";
      const appVersion = String(b.app_version ?? "0.2.29").trim() || "0.2.29";

      const { data: dev } = await supabase
        .from("devices")
        .select("banned, first_seen_ms, relay_url, internal_ip, external_ip")
        .eq("device_id", deviceId)
        .maybeSingle();
      if (dev?.banned) {
        return json(403, { error: "Bu cihaz yönetici tarafından engellendi." });
      }

      const { data: existingAlias } = await supabase
        .from("aliases")
        .select("alias, device_id, recovery_count, created_at_ms")
        .eq("alias", norm)
        .maybeSingle();
      if (existingAlias && existingAlias.device_id !== deviceId) {
        return json(409, { error: "Bu isim başka bir kullanıcı tarafından alınmış." });
      }

      const now = nowMs();
      const recoveryKey = generateRecoveryKey64();
      const groupedKey = formatRecoveryKey(recoveryKey);
      const recoveryHash = await hashSecret(recoveryKey);

      const { error: aliasErr } = await supabase.from("aliases").upsert({
        alias: norm,
        device_id: deviceId,
        endpoint_id: endpointId,
        email,
        recovery_hash: recoveryHash,
        recovery_count: existingAlias?.recovery_count ?? 0,
        created_at_ms: existingAlias?.created_at_ms ?? now,
        updated_at_ms: now,
      });
      if (aliasErr) {
        return json(500, { error: `Takma ad kaydedilemedi: ${aliasErr.message}` });
      }

      await supabase.from("devices").upsert({
        device_id: deviceId,
        endpoint_id: endpointId,
        relay_url: dev?.relay_url ?? null,
        internal_ip: dev?.internal_ip ?? null,
        external_ip: dev?.external_ip ?? null,
        hostname,
        alias: norm,
        os,
        app_version: appVersion,
        banned: false,
        active_in: 0,
        active_out: 0,
        first_seen_ms: dev?.first_seen_ms ?? now,
        last_seen_ms: now,
      });

      const formattedId = formatDeviceId(deviceId);
      const subject = `MYL AI DESK Takma Adınız Kaydedildi: ${norm}`;
      const text =
        `Merhaba,\n\nMYL AI DESK takma adınız başarıyla kaydedildi.\n\n` +
        `Takma Ad: ${norm}\n` +
        `16 Haneli ID: ${formattedId}\n` +
        `64 Haneli Kurtarma Anahtarı:\n${groupedKey}\n\n` +
        `Format sonrası bu ismi geri almak için hem bu anahtar hem de e-postanıza gönderilecek 6 haneli doğrulama kodu gerekecektir.\n`;
      const html =
        `<div style="font-family:Segoe UI,Arial,sans-serif;max-width:560px;margin:0 auto;padding:24px;background:#0b1220;color:#e2e8f0;border-radius:12px">` +
        `<h2 style="margin:0 0 12px;color:#38bdf8">MYL AI DESK — Takma Ad Kaydedildi</h2>` +
        `<p>Takma Ad: <strong>${escapeHtml(norm)}</strong><br/>16 Haneli ID: <code>${escapeHtml(formattedId)}</code></p>` +
        `<p style="margin:16px 0 6px;color:#94a3b8;font-size:12px">64 Haneli Kurtarma Anahtarınız:</p>` +
        `<pre style="background:#020617;border:1px solid #334155;padding:12px;border-radius:8px;color:#34d399;white-space:pre-wrap;font-size:13px">${escapeHtml(groupedKey)}</pre>` +
        `<p style="color:#94a3b8;font-size:12px;margin-top:16px">Format sonrası bu ismi geri almak için hem bu anahtar hem de e-postanıza gönderilecek 6 haneli doğrulama kodu gerekecektir.</p>` +
        `</div>`;

      const mailRes = await deliverEmail({
        to: email,
        subject,
        text,
        html,
        kind: "recovery_key",
        otpMeta: { app: "MYL AI DESK", alias: norm, device_id: formattedId },
        triggerAuthFallback: true,
      });

      await addAuditLog(
        "alias_claimed",
        email,
        norm,
        `Device=${deviceId} mail_mode=${mailRes.deliveryMode} sent=${mailRes.sent}`,
      );

      return json(200, {
        alias: norm,
        email,
        recovery_key: recoveryKey,
        claimed_at_ms: now,
        mail_delivery_mode: mailRes.deliveryMode,
        mail_sent: mailRes.sent,
      });
    }

    // POST /recover/request
    if (req.method === "POST" && route === "/recover/request") {
      const b = await req.json().catch(() => ({}));
      const norm = normalizeAlias(String(b.alias ?? ""));
      const email = validateEmail(String(b.email ?? ""));
      const cleanKey = normalizeRecoveryKey(String(b.recovery_key ?? ""));
      if (!norm || !email || cleanKey.length !== 64) {
        return json(400, {
          error: "Takma ad, e-posta ve 64 haneli kurtarma anahtarını eksiksiz girin.",
        });
      }

      const now = nowMs();
      const { data: lim } = await supabase
        .from("recovery_attempts")
        .select("failures, locked_until_ms")
        .eq("alias", norm)
        .maybeSingle();
      if (lim && Number(lim.locked_until_ms) > now) {
        return json(429, { error: "Çok fazla hatalı kurtarma denemesi. 60 sn bekleyin." });
      }

      const { data: existing } = await supabase
        .from("aliases")
        .select("alias, email, recovery_hash")
        .eq("alias", norm)
        .maybeSingle();
      if (!existing) {
        return json(404, { error: "Bu takma ad veritabanında bulunamadı." });
      }

      const emailOk = (existing.email ?? "").toLowerCase() === email;
      const keyOk = typeof existing.recovery_hash === "string" &&
        (await verifySecret(cleanKey, existing.recovery_hash));
      if (!emailOk || !keyOk) {
        const failures = Number(lim?.failures ?? 0) + 1;
        const lockedUntil = failures >= 5 ? now + 60_000 : 0;
        await supabase.from("recovery_attempts").upsert({
          alias: norm,
          failures: lockedUntil > 0 ? 0 : failures,
          locked_until_ms: lockedUntil,
        });
        return json(401, { error: "E-posta veya 64 haneli kurtarma anahtarı eşleşmedi." });
      }

      await supabase.from("recovery_attempts").upsert({
        alias: norm,
        failures: 0,
        locked_until_ms: 0,
      });

      const challengeId = crypto.randomUUID();
      const hasDirectMailer = RESEND_API_KEY !== "" ||
        (SMTP_HOST !== "" && SMTP_USER !== "" && SMTP_PASS !== "");

      let otpHash = "";
      let deliveryMode = "supabase_outbox";

      if (hasDirectMailer) {
        const otp = generateOtp6();
        otpHash = await hashSecret(otp);
        const subject = `MYL AI DESK Doğrulama Kodu: ${otp}`;
        const text =
          `Merhaba,\n\n${norm} takma adınızı yeni cihaza aktarmak için 6 haneli doğrulama kodunuz:\n\n    ${otp}\n\nBu kod 10 dakika geçerlidir.\n`;
        const html =
          `<div style="font-family:Segoe UI,Arial,sans-serif;max-width:480px;margin:0 auto;padding:24px;background:#0b1220;color:#e2e8f0;border-radius:12px">` +
          `<h2 style="margin:0 0 12px;color:#38bdf8">MYL AI DESK — Doğrulama Kodu</h2>` +
          `<p><strong>${escapeHtml(norm)}</strong> takma adınızı geri almak için kodunuz:</p>` +
          `<div style="font-size:28px;letter-spacing:6px;font-weight:700;text-align:center;background:#020617;border:1px solid #334155;padding:16px;border-radius:10px;color:#34d399;margin:16px 0">${otp}</div>` +
          `<p style="color:#94a3b8;font-size:12px">Bu kod 10 dakika geçerlidir.</p></div>`;
        const m = await deliverEmail({
          to: existing.email,
          subject,
          text,
          html,
          kind: "otp_code",
          otpMeta: { app: "MYL AI DESK", alias: norm },
          triggerAuthFallback: false,
        });
        deliveryMode = m.deliveryMode;
      } else {
        const authRes = await sendViaSupabaseAuthOtp(existing.email, {
          app: "MYL AI DESK",
          alias: norm,
          purpose: "alias_recovery",
        });
        if (authRes.sent) {
          otpHash = "supabase_auth_otp";
          deliveryMode = "supabase_auth_email";
        } else {
          const otp = generateOtp6();
          otpHash = await hashSecret(otp);
          await deliverEmail({
            to: existing.email,
            subject: `MYL AI DESK Doğrulama Kodu: ${otp}`,
            text: `Alias: ${norm}\nDoğrulama Kodu: ${otp}\nNot: ${authRes.error ?? "Supabase dahili mail limiti"}`,
            html: `<p>${escapeHtml(norm)}: <strong>${otp}</strong></p>`,
            kind: "otp_code",
            otpMeta: {},
            triggerAuthFallback: false,
          });
          deliveryMode = "supabase_outbox";
        }
      }

      await supabase.from("recovery_otps").insert({
        challenge_id: challengeId,
        alias: norm,
        email: existing.email,
        otp_hash: otpHash,
        attempts: 0,
        expires_at_ms: now + OTP_TTL_MS,
        used: false,
        created_at_ms: now,
      });

      await addAuditLog("recovery_otp_sent", existing.email, norm, `delivery_mode=${deliveryMode}`);

      return json(200, {
        challenge_id: challengeId,
        masked_email: maskEmail(existing.email),
        expires_in_secs: Math.floor(OTP_TTL_MS / 1000),
        delivery_mode: deliveryMode,
      });
    }

    // POST /recover/confirm
    if (req.method === "POST" && route === "/recover/confirm") {
      const b = await req.json().catch(() => ({}));
      const challengeId = String(b.challenge_id ?? "").trim();
      const otpCode = String(b.otp_code ?? "").trim();
      const newEndpointId = String(b.new_endpoint_id ?? "").trim();
      const newDeviceId = normalizeDeviceId(String(b.new_device_id ?? ""));
      const restoreOriginal = Boolean(b.restore_original_device_id ?? false);
      if (!challengeId || !/^\d{6}$/.test(otpCode)) {
        return json(400, { error: "Doğrulama kodu 6 haneli rakam olmalıdır." });
      }

      const { data: otpRec } = await supabase
        .from("recovery_otps")
        .select("*")
        .eq("challenge_id", challengeId)
        .maybeSingle();
      if (!otpRec) return json(404, { error: "Doğrulama isteği bulunamadı." });
      if (otpRec.used) return json(400, { error: "Bu doğrulama kodu daha önce kullanıldı." });
      if (Number(otpRec.expires_at_ms) < nowMs()) {
        return json(400, { error: "Doğrulama kodunun süresi doldu." });
      }
      if (Number(otpRec.attempts) >= OTP_MAX_ATTEMPTS) {
        return json(429, { error: "Çok fazla hatalı kod denemesi." });
      }

      const valid = otpRec.otp_hash === "supabase_auth_otp"
        ? await verifySupabaseAuthOtp(otpRec.email, otpCode)
        : await verifySecret(otpCode, String(otpRec.otp_hash));

      if (!valid) {
        await supabase
          .from("recovery_otps")
          .update({ attempts: Number(otpRec.attempts) + 1 })
          .eq("challenge_id", challengeId);
        return json(401, { error: "Doğrulama kodu hatalı." });
      }

      await supabase
        .from("recovery_otps")
        .update({ used: true })
        .eq("challenge_id", challengeId);

      const { data: aliasRow } = await supabase
        .from("aliases")
        .select("*")
        .eq("alias", otpRec.alias)
        .maybeSingle();
      if (!aliasRow) return json(404, { error: "Takma ad bulunamadı." });

      const restoredDeviceId = restoreOriginal
        ? String(aliasRow.device_id)
        : (newDeviceId ?? String(aliasRow.device_id));
      const now = nowMs();

      await supabase
        .from("aliases")
        .update({
          device_id: restoredDeviceId,
          endpoint_id: newEndpointId || aliasRow.endpoint_id,
          recovery_count: Number(aliasRow.recovery_count ?? 0) + 1,
          updated_at_ms: now,
        })
        .eq("alias", otpRec.alias);

      await supabase
        .from("devices")
        .update({
          alias: otpRec.alias,
          endpoint_id: newEndpointId || aliasRow.endpoint_id,
          last_seen_ms: now,
        })
        .eq("device_id", restoredDeviceId);

      await addAuditLog(
        "alias_recovered",
        otpRec.email,
        otpRec.alias,
        `restored_device_id=${restoredDeviceId}`,
      );

      return json(200, {
        alias: otpRec.alias,
        restored_device_id: restoredDeviceId,
        recovered_at_ms: now,
      });
    }

    return json(404, { error: `Bilinmeyen uç nokta: ${route}` });
  } catch (e) {
    return json(500, { error: e instanceof Error ? e.message : String(e) });
  }
});
