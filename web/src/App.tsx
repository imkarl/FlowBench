import { BrowserRouter, Navigate, Route, Routes } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { Layout } from './components/Layout';
import { NewTaskProvider } from './components/NewTaskProvider';
import { ToastProvider } from './components/ToastProvider';
import { DashboardPage } from './pages/DashboardPage';
import { ImportPage } from './pages/ImportPage';
import { PipelineConfigPage } from './pages/PipelineConfigPage';
import { ReposPage } from './pages/ReposPage';
import { SettingsPage } from './pages/SettingsPage';
import { WorkItemDetailPage } from './pages/WorkItemDetailPage';

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: 1,
      staleTime: 2000,
    },
  },
});

export function AppRoutes() {
  return (
    <Routes>
      <Route path="/" element={<DashboardPage />} />
      <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
      <Route path="/import" element={<ImportPage />} />
      <Route path="/import/:id" element={<ImportPage />} />
      <Route path="/repos" element={<ReposPage />} />
      <Route path="/pipeline" element={<PipelineConfigPage />} />
      <Route path="/settings" element={<SettingsPage />} />
      {/* Former standalone pages, kept so bookmarks still work. */}
      <Route path="/archived" element={<Navigate to="/?view=archived" replace />} />
      <Route path="/prompts" element={<Navigate to="/pipeline?tab=prompts" replace />} />
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
  );
}

export function App() {
  return (
    <QueryClientProvider client={queryClient}>
      <ToastProvider>
        <BrowserRouter>
          <NewTaskProvider>
            <Layout>
              <AppRoutes />
            </Layout>
          </NewTaskProvider>
        </BrowserRouter>
      </ToastProvider>
    </QueryClientProvider>
  );
}
