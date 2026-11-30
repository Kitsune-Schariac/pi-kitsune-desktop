// 场景 1 多 Agent 群聊工作台 Zustand store
import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import type {
  CreateRoomMemberInput,
  MemberTurnLiveState,
  RelaySuggestion,
  RoomEvent,
  RoomMember,
  RoomMeta,
  RoomRoutingConfig,
  RoomSummary,
  TranscriptRecord,
} from "../lib/room";
import { useSessionStore } from "./session";

/** 稳定的空引用常量：Zustand v5 (React 19 useSyncExternalStore) 严禁 selector 内返回新字面量 `[]`/`{}` */
export const EMPTY_ROOM_RECORDS: TranscriptRecord[] = [];
export const EMPTY_ROOM_LIVE: Record<string, MemberTurnLiveState> = {};

interface RoomsStore {
  rooms: RoomSummary[];
  loaded: boolean;
  activeRoomId: string | null;
  metaById: Record<string, RoomMeta>;
  recordsById: Record<string, TranscriptRecord[]>;
  /** roomId -> (memberId -> MemberTurnLiveState) */
  liveByRoom: Record<string, Record<string, MemberTurnLiveState>>;
  relayByRoom: Record<string, RelaySuggestion | null>;
  loadingRoomId: string | null;

  handleEvent: (ev: RoomEvent) => void;
  loadRooms: () => Promise<void>;
  openRoom: (roomId: string) => Promise<void>;
  closeActiveRoom: () => void;
  createRoom: (
    title: string,
    cwd: string,
    members: CreateRoomMemberInput[],
    routing?: Partial<RoomRoutingConfig>,
  ) => Promise<RoomMeta>;
  updateRoomMeta: (
    roomId: string,
    patch: { title?: string; routing?: RoomRoutingConfig; members?: RoomMember[] },
  ) => Promise<RoomMeta>;
  deleteRoom: (roomId: string) => Promise<void>;
  sendMessage: (roomId: string, text: string, mentions?: string[]) => Promise<void>;
  confirmRelay: (roomId: string) => Promise<void>;
  dismissRelay: (roomId: string) => void;
  stopAll: (roomId: string) => Promise<void>;
}

export const useRoomsStore = create<RoomsStore>((set, get) => ({
  rooms: [],
  loaded: false,
  activeRoomId: null,
  metaById: {},
  recordsById: {},
  liveByRoom: {},
  relayByRoom: {},
  loadingRoomId: null,

  handleEvent: (ev) => {
    if (ev.type === "room_record_appended") {
      set((state) => {
        const prev = state.recordsById[ev.roomId] ?? [];
        if (prev.some((r) => r.seq === ev.record.seq)) return state;
        const next = [...prev, ev.record].sort((a, b) => a.seq - b.seq);
        // 顺手刷新侧栏列表的预览与时间
        const rooms = state.rooms.map((r) => {
          if (r.roomId !== ev.roomId) return r;
          let preview = r.lastPreview;
          if (ev.record.type === "user_message") {
            preview = ev.record.text.split("\n")[0].slice(0, 60);
          } else if (ev.record.type === "agent_message" && ev.record.text.trim()) {
            preview = `${ev.record.alias}: ${ev.record.text.split("\n")[0].slice(0, 50)}`;
          }
          return { ...r, updatedAt: Date.now(), lastPreview: preview };
        });
        return {
          recordsById: { ...state.recordsById, [ev.roomId]: next },
          rooms,
        };
      });
      return;
    }

    if (ev.type === "room_meta_updated") {
      set((state) => ({
        metaById: { ...state.metaById, [ev.roomId]: ev.meta },
        rooms: state.rooms.map((r) =>
          r.roomId === ev.roomId
            ? {
                ...r,
                title: ev.meta.title,
                updatedAt: ev.meta.updatedAt,
                members: ev.meta.members.map((m) => ({
                  memberId: m.memberId,
                  agentKind: m.agentKind,
                  alias: m.alias,
                  muted: m.muted,
                })),
              }
            : r,
        ),
      }));
      return;
    }

    if (ev.type === "member_turn_state") {
      const meta = get().metaById[ev.roomId];
      if (ev.state === "running" && ev.workerSessionId) {
        useSessionStore.getState().ensureHiddenSession(ev.workerSessionId, {
          agentKind: ev.agentKind,
          cwd: meta?.cwd ?? "",
          role: "room",
          label: ev.alias,
        });
      }
      set((state) => {
        const roomLive = { ...(state.liveByRoom[ev.roomId] ?? {}) };
        if (ev.state === "running") {
          roomLive[ev.memberId] = {
            memberId: ev.memberId,
            alias: ev.alias,
            agentKind: ev.agentKind,
            workerSessionId: ev.workerSessionId,
            state: "running",
            readOnly: ev.readOnly,
            replyToSeq: ev.replyToSeq,
            hop: ev.hop,
            startedAt: Date.now(),
          };
        } else {
          delete roomLive[ev.memberId];
        }
        return {
          liveByRoom: { ...state.liveByRoom, [ev.roomId]: roomLive },
        };
      });
      return;
    }

    if (ev.type === "relay_suggested") {
      set((state) => ({
        relayByRoom: {
          ...state.relayByRoom,
          [ev.roomId]: {
            roomId: ev.roomId,
            fromMemberId: ev.fromMemberId,
            fromAlias: ev.fromAlias,
            targetMemberIds: ev.targetMemberIds,
            targetAliases: ev.targetAliases,
            triggerSeq: ev.triggerSeq,
            hop: ev.hop,
            promptPreview: ev.promptPreview,
          },
        },
      }));
    }
  },

  loadRooms: async () => {
    try {
      const list = await invoke<RoomSummary[]>("list_rooms");
      set({ rooms: Array.isArray(list) ? list : [], loaded: true });
    } catch {
      set({ loaded: true });
    }
  },

  openRoom: async (roomId) => {
    set({ activeRoomId: roomId, loadingRoomId: roomId });
    try {
      const data = await invoke<{ meta: RoomMeta; records: TranscriptRecord[] }>("get_room_detail", {
        roomId,
      });
      set((state) => ({
        metaById: { ...state.metaById, [roomId]: data.meta },
        recordsById: { ...state.recordsById, [roomId]: data.records ?? [] },
        liveByRoom: state.liveByRoom[roomId]
          ? state.liveByRoom
          : { ...state.liveByRoom, [roomId]: {} },
        loadingRoomId: state.loadingRoomId === roomId ? null : state.loadingRoomId,
      }));
    } catch (e) {
      set((state) => ({
        loadingRoomId: state.loadingRoomId === roomId ? null : state.loadingRoomId,
      }));
      useSessionStore.getState().notify(`打开群聊失败: ${String(e)}`, "error");
    }
  },

  closeActiveRoom: () => set({ activeRoomId: null }),

  createRoom: async (title, cwd, members, routing) => {
    const meta = await invoke<RoomMeta>("create_room", {
      title,
      cwd,
      members,
      routing: routing
        ? {
            defaultMode: routing.defaultMode ?? "last_or_moderator",
            moderatorMemberId: routing.moderatorMemberId ?? null,
            lastTargetMemberId: routing.lastTargetMemberId ?? null,
            autoRelay: routing.autoRelay ?? false,
            maxHops: routing.maxHops ?? 2,
          }
        : null,
    });
    set((state) => ({
      metaById: { ...state.metaById, [meta.roomId]: meta },
      recordsById: { ...state.recordsById, [meta.roomId]: [] },
      liveByRoom: { ...state.liveByRoom, [meta.roomId]: {} },
      activeRoomId: meta.roomId,
      rooms: [
        {
          roomId: meta.roomId,
          title: meta.title,
          cwd: meta.cwd,
          updatedAt: meta.updatedAt,
          members: meta.members.map((m) => ({
            memberId: m.memberId,
            agentKind: m.agentKind,
            alias: m.alias,
            muted: m.muted,
          })),
          lastPreview: "",
        },
        ...state.rooms.filter((r) => r.roomId !== meta.roomId),
      ],
    }));
    return meta;
  },

  updateRoomMeta: async (roomId, patch) => {
    const meta = await invoke<RoomMeta>("update_room_meta", {
      roomId,
      title: patch.title ?? null,
      routing: patch.routing ?? null,
      members: patch.members ?? null,
    });
    set((state) => ({
      metaById: { ...state.metaById, [roomId]: meta },
    }));
    return meta;
  },

  deleteRoom: async (roomId) => {
    await invoke("delete_room", { roomId });
    set((state) => {
      const metaById = { ...state.metaById };
      const recordsById = { ...state.recordsById };
      const liveByRoom = { ...state.liveByRoom };
      const relayByRoom = { ...state.relayByRoom };
      delete metaById[roomId];
      delete recordsById[roomId];
      delete liveByRoom[roomId];
      delete relayByRoom[roomId];
      return {
        rooms: state.rooms.filter((r) => r.roomId !== roomId),
        activeRoomId: state.activeRoomId === roomId ? null : state.activeRoomId,
        metaById,
        recordsById,
        liveByRoom,
        relayByRoom,
      };
    });
  },

  sendMessage: async (roomId, text, mentions) => {
    set((state) => ({ relayByRoom: { ...state.relayByRoom, [roomId]: null } }));
    await invoke<number>("send_room_message", {
      roomId,
      text,
      mentions: mentions && mentions.length > 0 ? mentions : null,
    });
  },

  confirmRelay: async (roomId) => {
    const sug = get().relayByRoom[roomId];
    if (!sug) return;
    set((state) => ({ relayByRoom: { ...state.relayByRoom, [roomId]: null } }));
    await invoke("confirm_room_relay", {
      roomId,
      targetMemberIds: sug.targetMemberIds,
      triggerSeq: sug.triggerSeq,
      hop: sug.hop,
    });
  },

  dismissRelay: (roomId) =>
    set((state) => ({ relayByRoom: { ...state.relayByRoom, [roomId]: null } })),

  stopAll: async (roomId) => {
    await invoke<number>("stop_room_all", { roomId });
  },
}));
