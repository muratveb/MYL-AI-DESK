import React from "react";
import type { AppSettings, InstallStatus } from "../types";
import { IconArrowRight, IconShield } from "./Icons";

interface Props {
  installStatus: InstallStatus;
  settings: AppSettings;
  onOpenInstall: () => void;
  onLaunchInstalled: () => void;
  onOpenSettings: () => void;
}

export const InstallRail: React.FC<Props> = ({
  installStatus,
  settings,
  onOpenInstall,
  onLaunchInstalled,
  onOpenSettings,
}) => {
  const accessLabel = !settings.require_consent
    ? "Otomatik Kabul Açık"
    : settings.allow_unattended
      ? "Şifreli Erişim Hazır"
      : "Onaylı Erişim Modu";

  const accessTone = !settings.require_consent
    ? "bg-emerald-500/12 border-emerald-400/30 text-emerald-300"
    : settings.allow_unattended
      ? "bg-sky-500/12 border-sky-400/30 text-sky-300"
      : "bg-white/[0.04] border-white/[0.1] text-slate-300";

  return (
    <aside
      className="w-60 shrink-0 h-full overflow-y-auto px-4 py-6 flex flex-col justify-between gap-6 border-r border-white/[0.06]"
      style={{
        background:
          "linear-gradient(180deg, rgba(14,22,38,0.92) 0%, rgba(9,14,24,0.96) 100%)",
      }}
    >
      <div className="space-y-5">
        {/* Portable badge */}
        <div className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full bg-amber-500/10 border border-amber-400/25 text-amber-300 text-[10px] font-semibold uppercase tracking-wider">
          <span className="w-1.5 h-1.5 rounded-full bg-amber-400" />
          Taşınabilir Mod
        </div>

        {/* Heading */}
        <div className="space-y-1.5">
          <h2 className="text-[15px] font-bold text-slate-100 leading-snug">
            MYL AI DESK&apos;i Kur
          </h2>
          <p className="text-[11.5px] text-slate-400 leading-relaxed">
            Bu dosya tek başına çalışır ve hemen bağlantı kabul eder. İsterseniz bilgisayara
            kalıcı olarak kurabilirsiniz.
          </p>
        </div>

        {/* Benefits */}
        <ul className="space-y-2.5 text-[11.5px] text-slate-300">
          {[
            "Program dizinine temiz kurulum",
            "Her yeniden başlatmada otomatik başlar",
            "Arka plan servisi / zamanlanmış görev",
            "Başlat Menüsü ve Masaüstü kısayolu",
          ].map((item) => (
            <li key={item} className="flex items-start gap-2">
              <span className="mt-1 w-4 h-4 rounded-full bg-sky-500/15 border border-sky-400/30 text-sky-300 flex items-center justify-center text-[9px] shrink-0">
                ✓
              </span>
              <span className="leading-snug">{item}</span>
            </li>
          ))}
        </ul>

        {/* Actions */}
        <div className="space-y-2 pt-1">
          {installStatus.is_installed && (
            <button
              onClick={onLaunchInstalled}
              className="w-full py-2 px-3 rounded-xl bg-emerald-600/90 hover:bg-emerald-500 text-white text-xs font-semibold flex items-center justify-center gap-1.5 cursor-pointer transition-colors"
            >
              <span>Kurulu Sürümü Başlat</span>
            </button>
          )}
          <button
            onClick={onOpenInstall}
            className="w-full py-2.5 px-3 rounded-xl bg-sky-500 hover:bg-sky-400 text-slate-950 text-xs font-bold flex items-center justify-center gap-1.5 cursor-pointer transition-colors shadow-lg shadow-sky-900/30"
          >
            <span>
              {installStatus.is_installed ? "Güncelle / Yeniden Kur" : "Bu Cihaza Kur"}
            </span>
            <IconArrowRight className="w-3.5 h-3.5" />
          </button>
          {installStatus.is_installed && installStatus.install_path && (
            <div className="text-[10px] font-mono text-slate-500 break-all leading-tight pt-1">
              Kurulu: {installStatus.install_path}
            </div>
          )}
        </div>
      </div>

      {/* Bottom: Incoming access quick status */}
      <div
        className="rounded-xl p-3 space-y-2.5"
        style={{
          background: "rgba(255,255,255,0.025)",
          border: "1px solid var(--hairline)",
        }}
      >
        <div className="flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wider text-slate-400">
          <IconShield className="w-3.5 h-3.5 text-sky-400" />
          <span>Gelen Bağlantı</span>
        </div>
        <div
          className={`px-2.5 py-1.5 rounded-lg border text-[11px] font-medium ${accessTone}`}
        >
          {accessLabel}
        </div>
        <p className="text-[10.5px] text-slate-500 leading-snug">
          Bilgisayardan ayrılmadan önce şifreli gözetimsiz erişim açabilirsiniz.
        </p>
        <button
          onClick={onOpenSettings}
          className="w-full py-1.5 rounded-lg bg-white/[0.05] hover:bg-white/[0.1] border border-white/[0.08] text-slate-200 text-[11px] font-medium cursor-pointer transition-colors"
        >
          Erişim Ayarla
        </button>
      </div>
    </aside>
  );
};
