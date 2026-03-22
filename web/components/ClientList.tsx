// SNOWCODE - ソフトウェア製品
// (C) SNOWCODE
// 開発者: 雪符しき
// https://snowcode.jp
// 問い合わせ: info@snowcode.jp

"use client";

import { useEffect, useState, useCallback } from "react";
import type { ConnectedClient } from "@/lib/types";
import Link from "next/link";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import {
  faCircle,
  faEye,
  faFolderOpen,
  faEject,
  faFolderPlus,
  faComputer,
  faUsers,
  faDownload,
} from "@fortawesome/free-solid-svg-icons";
import { useToast } from "@/components/Toast";
import { useAuth } from "@/components/AuthProvider";

interface MountInfo {
  url: string;
  mount_point: string;
  raw: string;
}

export function ClientList() {
  const [clients, setClients] = useState<ConnectedClient[]>([]);
  const [ip, setIp] = useState("...");
  const [mountPath, setMountPath] = useState("~/Public/mount");
  const [mounting, setMounting] = useState<Record<string, boolean>>({});
  const [syncing, setSyncing] = useState<Record<string, boolean>>({});
  const [mounts, setMounts] = useState<MountInfo[]>([]);
  const { showToast } = useToast();
  const { authHeaders } = useAuth();

  const fetchClients = useCallback(async () => {
    const res = await fetch("/api/clients", { headers: authHeaders() });
    if (res.ok) setClients(await res.json());
  }, []);

  const fetchMounts = useCallback(async () => {
    try {
      const res = await fetch("/api/mounts", { headers: authHeaders() });
      if (res.ok) setMounts(await res.json());
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    setIp(window.location.hostname);
    fetchClients();
    fetchMounts();
    const interval = setInterval(() => {
      fetchClients();
      fetchMounts();
    }, 3000);
    return () => clearInterval(interval);
  }, [fetchClients, fetchMounts]);

  const isMounted = (clientId: string) => {
    return mounts.some((m) => m.url.includes(clientId) || m.mount_point.includes(clientId.slice(0, 8)));
  };

  const getMountPoint = (clientId: string) => {
    const m = mounts.find((m) => m.url.includes(clientId) || m.mount_point.includes(clientId.slice(0, 8)));
    return m?.mount_point || "";
  };

  const handleMount = async (clientId: string) => {
    setMounting((prev) => ({ ...prev, [clientId]: true }));
    try {
      const res = await fetch("/api/mount", {
        method: "POST",
        headers: { "Content-Type": "application/json", ...authHeaders() },
        body: JSON.stringify({ client_id: clientId, mount_path: mountPath }),
      });
      const data = await res.json();
      if (res.ok && data.ok) {
        showToast("success", `Mounted: ${data.mount_point}`);
        fetchMounts();
      } else {
        showToast("error", data.error || "Failed to mount");
      }
    } catch {
      showToast("error", "Failed to communicate with server");
    } finally {
      setMounting((prev) => ({ ...prev, [clientId]: false }));
    }
  };

  const handleUnmount = async (clientId: string) => {
    const mp = getMountPoint(clientId);
    if (!mp) return;
    setMounting((prev) => ({ ...prev, [clientId]: true }));
    try {
      const res = await fetch("/api/unmount", {
        method: "POST",
        headers: { "Content-Type": "application/json", ...authHeaders() },
        body: JSON.stringify({ mount_path: mp }),
      });
      const data = await res.json();
      if (res.ok && data.ok) {
        showToast("success", "Unmounted successfully");
        fetchMounts();
      } else {
        showToast("error", data.error || "Failed to unmount");
      }
    } catch {
      showToast("error", "Failed to communicate with server");
    } finally {
      setMounting((prev) => ({ ...prev, [clientId]: false }));
    }
  };

  const handleSync = async (clientId: string, folderName: string) => {
    const dest = prompt("コピー先パス:", `~/Projects/${folderName}`);
    if (!dest) return;
    setSyncing((prev) => ({ ...prev, [clientId]: true }));
    showToast("info", "同期開始...");
    try {
      const res = await fetch("/api/sync", {
        method: "POST",
        headers: { "Content-Type": "application/json", ...authHeaders() },
        body: JSON.stringify({ client_id: clientId, dest }),
      });
      const data = await res.json();
      if (res.ok && data.ok) {
        const mb = (data.bytes / 1048576).toFixed(1);
        const sec = (data.elapsed_ms / 1000).toFixed(1);
        showToast(
          "success",
          `完了: ${data.files} files, ${data.dirs} dirs, ${mb} MB (${sec}s)`,
        );
      } else {
        showToast("error", data.error || "Sync failed");
      }
    } catch {
      showToast("error", "Failed to communicate with server");
    } finally {
      setSyncing((prev) => ({ ...prev, [clientId]: false }));
    }
  };

  if (clients.length === 0) {
    return (
      <div className="card" style={{ textAlign: "center", padding: "40px 25px" }}>
        <FontAwesomeIcon
          icon={faComputer}
          style={{ fontSize: 32, color: "rgba(126, 184, 216, 0.4)", marginBottom: 12 }}
        />
        <p style={{ color: "#4a7c9b", fontWeight: 500 }}>No connected clients</p>
        <p style={{ fontSize: 12, color: "#7eb8d8", marginTop: 6 }}>
          Open the connection HTML on a Windows PC to share a folder
        </p>
      </div>
    );
  }

  return (
    <div>
      {/* Mount path setting */}
      <div className="card" style={{ marginBottom: 20 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 10, marginBottom: 12 }}>
          <FontAwesomeIcon icon={faFolderPlus} style={{ color: "#7eb8d8" }} />
          <label className="form-label" style={{ marginBottom: 0 }}>
            Mount Destination
          </label>
        </div>
        <input
          type="text"
          value={mountPath}
          onChange={(e) => setMountPath(e.target.value)}
          className="form-input"
          style={{ fontFamily: "monospace" }}
          placeholder="~/Public/mount"
        />
      </div>

      {/* Client list */}
      <div className="card" style={{ padding: 0, overflow: "hidden" }}>
        <div className="card-header" style={{ padding: "18px 25px", margin: 0, borderRadius: "20px 20px 0 0" }}>
          <div className="card-title">
            <FontAwesomeIcon icon={faUsers} />
            Connected Clients
          </div>
        </div>
        <div className="table-wrapper">
          <table className="table">
            <thead>
              <tr>
                <th>Status</th>
                <th>Client</th>
                <th>Folder</th>
                <th style={{ textAlign: "right" }}>Actions</th>
              </tr>
            </thead>
            <tbody>
              {clients.map((client) => {
                const mounted = isMounted(client.id);
                const mp = getMountPoint(client.id);
                return (
                  <tr key={client.id}>
                    <td>
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <span className="status-badge status-online">
                          <FontAwesomeIcon icon={faCircle} style={{ fontSize: 6 }} />
                          Connected
                        </span>
                        {mounted && (
                          <span className="status-badge status-mounted">
                            Mounted
                          </span>
                        )}
                      </div>
                    </td>
                    <td>
                      <div style={{ fontWeight: 600, color: "#4a7c9b" }}>{client.name}</div>
                      <div style={{ fontSize: 11, fontFamily: "monospace", color: "#7eb8d8", marginTop: 2 }}>
                        {client.id.slice(0, 8)}...
                      </div>
                    </td>
                    <td>
                      <div style={{ color: "#4a6b7c" }}>{client.folder_name}</div>
                      {mounted && mp && (
                        <div style={{ fontSize: 11, fontFamily: "monospace", color: "#388e3c", marginTop: 2 }}>
                          {mp}
                        </div>
                      )}
                    </td>
                    <td style={{ textAlign: "right" }}>
                      <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                        <Link href={`/browse?client=${client.id}`} className="btn btn-sm">
                          <FontAwesomeIcon icon={faEye} />
                          Browse
                        </Link>
                        <button
                          onClick={() => handleSync(client.id, client.folder_name)}
                          disabled={syncing[client.id]}
                          className="btn btn-sm"
                          style={{
                            background: "linear-gradient(135deg, #42a5f5 0%, #1976d2 100%)",
                            boxShadow: "0 4px 15px rgba(25, 118, 210, 0.3)",
                          }}
                        >
                          <FontAwesomeIcon icon={faDownload} />
                          {syncing[client.id] ? "Syncing..." : "Sync"}
                        </button>
                        {!mounted ? (
                          <button
                            onClick={() => handleMount(client.id)}
                            disabled={mounting[client.id]}
                            className="btn btn-sm"
                            style={{
                              background: "linear-gradient(135deg, #66bb6a 0%, #43a047 100%)",
                              boxShadow: "0 4px 15px rgba(67, 160, 71, 0.3)",
                            }}
                          >
                            <FontAwesomeIcon icon={faFolderOpen} />
                            {mounting[client.id] ? "Mounting..." : "Open in Finder"}
                          </button>
                        ) : (
                          <button
                            onClick={() => handleUnmount(client.id)}
                            disabled={mounting[client.id]}
                            className="btn btn-sm btn-danger"
                          >
                            <FontAwesomeIcon icon={faEject} />
                            Unmount
                          </button>
                        )}
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
