// Digital Assets' own interface at /dam/: assets waiting for approval and rights expiring, each asset
// seen whole (its video, sound, PDF or picture), with every record in the records frame's lists and forms.

import { useEffect } from "react";
import { Link, useRouteError } from "react-router";
import { shell, t } from "@ferrum/client";
import { EmptyState, ErrorState } from "@ferrum/kit";
import { mountApp, RequireAuth, setFrameMode } from "@ferrum/records/frame";
import "./styles.css";

const page = (name: "FormView" | "ListView" | "ReportView") => () => import("./records").then((m) => ({ Component: m[name] }));

function RouteError() {
  return <ErrorState error={useRouteError()} onRetry={() => window.location.reload()} />;
}

function NotFound() {
  return (
    <EmptyState title={t("Page not found")}>
      <Link to="/">{t("Go to the library")}</Link>
    </EmptyState>
  );
}

function Started() {
  useEffect(() => shell().ready(), []);
  return null;
}

setFrameMode("app", ["dam"]);

mountApp({
  route: "dam",
  catalogs: { ar: () => import("./locales/ar.json"), hi: () => import("./locales/hi.json") },
  routes: [
    // What people outside the workspace open, without signing in: one link to a set of assets.
    { path: "/s/:tenant/:token", errorElement: <RouteError />, lazy: () => import("./Shared").then((m) => ({ Component: m.SharedPage })) },
    {
      path: "/",
      element: (
        <>
          <Started />
          <RequireAuth />
        </>
      ),
      errorElement: <RouteError />,
      children: [
        { index: true, lazy: () => import("./Home").then((m) => ({ Component: m.Home })) },
        { path: "library", lazy: () => import("./LibraryPage").then((m) => ({ Component: m.Library })) },
        { path: "add", lazy: () => import("./AddPage").then((m) => ({ Component: m.Add })) },
        { path: "view/:id", lazy: () => import("./View").then((m) => ({ Component: m.View })) },
        { path: "e/:entity", lazy: page("ListView") },
        { path: "e/:entity/:id", lazy: page("FormView") },
        { path: "r/:name", lazy: page("ReportView") },
        { path: "*", element: <NotFound /> },
      ],
    },
  ],
});
