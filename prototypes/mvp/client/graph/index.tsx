// Contract between the whiteboard worker (project shell) and the graph worker.
// The shell imports these three panels; the graph worker replaces the placeholders
// with the real Cytoscape graph view, document views and activity list.
// Keep the exported names and props stable.

export interface GraphPanelProps {
  projectId: string;
}

export function GraphPanel({ projectId }: GraphPanelProps) {
  return <div className="graph-placeholder">Graph view for {projectId} (placeholder)</div>;
}

export function DocsPanel({ projectId }: GraphPanelProps) {
  return <div className="graph-placeholder">Document views for {projectId} (placeholder)</div>;
}

export function ActivityPanel({ projectId }: GraphPanelProps) {
  return <div className="graph-placeholder">Activity for {projectId} (placeholder)</div>;
}
