// Pure helpers of the enrollment card: code masking, the command to run on the child, and the loopback check.

import { t } from "../../core/i18n.js";

export const FALLBACK_ADDRESS_HINT = "192.168.x.x:8443";

/** `kyc1.eyJo…Xk3Q`: the first 8 and last 4 characters; short codes are not cut. */
export function maskCode(code, head = 8, tail = 4) {
  const text = String(code ?? "");
  return text.length <= head + tail + 1 ? text : `${text.slice(0, head)}…${text.slice(-tail)}`;
}

/** The command line to run on the child machine (the name is a validated slug, the code is URL-safe text). */
export function enrollCommand(code, name) {
  return `kotoyose-child-app enroll ${code} --name ${name}`;
}

/** One line for a Linux machine without the app: install the host's version of the child, then enroll it. */
export function installCommand(installer, code, name) {
  return `curl -fsSL ${installer.url} | bash -s -- child --version ${installer.version} --enroll ${code} --name ${name}`;
}

/** Host part of `host:port`, `[v6]:port`, a bare host or a pasted URL; lower-cased, without brackets. */
export function addressHost(address) {
  const text = String(address ?? "").trim().toLowerCase().replace(/^[a-z]+:\/\//, "").split(/[/?#]/)[0];
  if (text.startsWith("[")) {
    const end = text.indexOf("]");
    return end > 0 ? text.slice(1, end) : "";
  }
  const colons = text.split(":").length - 1;
  return colons === 1 ? text.slice(0, text.indexOf(":")) : text;
}

/** True when a child on another machine cannot reach this address: `localhost`, 127.0.0.0/8 or `::1`. */
export function isLoopbackAddress(address) {
  const host = addressHost(address);
  if (!host) return false;
  if (host === "localhost" || host.endsWith(".localhost") || host === "::1" || host === "0:0:0:0:0:0:0:1") return true;
  const octets = host.split(".");
  return octets.length === 4
    && octets.every((part) => /^\d{1,3}$/.test(part) && Number(part) <= 255)
    && Number(octets[0]) === 127;
}

export const LOOPBACK_WARNING =
  t("This address only reaches the host itself, so children on other machines cannot connect. Set KOTOYOSE_CHILD_ADDRESS on the host, or enter an address the child can reach.");

export const NOT_LISTENING_HINT =
  t("The host's child port is not enabled (KOTOYOSE_CHILD_PORT is not set), so no child can connect yet.");
