import { axiosInstance } from '@/api/axios.ts';

// Admin API of the extension (backend: routes/admin.rs). Responses keep the
// backend's snake_case keys; the pages read them as-is.
const base = '/api/admin/gate-routing';

/* eslint-disable @typescript-eslint/no-explicit-any */
export type Json = any;

export const api = {
  get: async (path: string, params?: Record<string, unknown>): Promise<Json> =>
    (await axiosInstance.get(`${base}${path}`, { params })).data,
  post: async (path: string, body?: unknown): Promise<Json> => (await axiosInstance.post(`${base}${path}`, body ?? {})).data,
  put: async (path: string, body?: unknown): Promise<Json> => (await axiosInstance.put(`${base}${path}`, body ?? {})).data,
  patch: async (path: string, body?: unknown): Promise<Json> =>
    (await axiosInstance.patch(`${base}${path}`, body ?? {})).data,
  del: async (path: string): Promise<Json> => (await axiosInstance.delete(`${base}${path}`)).data,
};

export const serverHostnames = async (server: string): Promise<Json> =>
  (await axiosInstance.get(`/api/client/servers/${server}/gate-routing`)).data;
