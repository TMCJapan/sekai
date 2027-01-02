import { createRouter, createWebHistory } from "vue-router";
import HomePage from "./routes/home/index.vue";
import LoginPage from "./routes/login/index.vue";
import AccountPage from "./routes/account/index.vue";
import AdminPage from "./routes/admin/index.vue";
import NewRepoPage from "./routes/new/index.vue";
import NewOrganizationPage from "./routes/new-organization/index.vue";
import DevicePage from "./routes/device/index.vue";
import OrganizationPage from "./routes/organization/index.vue";
import OrganizationFollowersPage from "./routes/organization-followers/index.vue";
import OrganizationSettingsPage from "./routes/organization-settings/index.vue";
import OrganizationSettingsGeneral from "./routes/organization-settings/general.vue";
import OrganizationSettingsMembers from "./routes/organization-settings/members.vue";
import RepositoryPage from "./routes/repository/index.vue";
import RepositoryCommitsPage from "./routes/repository-commits/index.vue";
import RepositoryStargazersPage from "./routes/repository-stargazers/index.vue";
import UserPage from "./routes/user/index.vue";
import UserFollowsPage from "./routes/user-follows/index.vue";

// Profile addresses are canonical UUIDs. Constraining the segment lets a
// non-UUID `/users/<name>` fall through to the organization/repository route.
const UUID_PARAM =
  "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";

export const router = createRouter({
  history: createWebHistory(import.meta.env.BASE_URL),
  routes: [
    { path: "/", name: "home", component: HomePage },
    { path: "/login", name: "login", component: LoginPage },
    { path: "/account", name: "account", component: AccountPage },
    { path: "/admin", name: "admin", component: AdminPage },
    { path: "/new", name: "new-repo", component: NewRepoPage },
    {
      path: "/organizations/new",
      name: "new-organization",
      component: NewOrganizationPage,
    },
    { path: "/device", name: "device", component: DevicePage },
    {
      path: "/organizations/:org/settings",
      component: OrganizationSettingsPage,
      children: [
        {
          path: "",
          name: "organization-settings",
          component: OrganizationSettingsGeneral,
        },
        {
          path: "members",
          name: "organization-settings-members",
          component: OrganizationSettingsMembers,
        },
      ],
    },
    {
      path: `/users/:id(${UUID_PARAM})`,
      name: "user",
      component: UserPage,
    },
    {
      path: `/users/:id(${UUID_PARAM})/following/organizations`,
      name: "user-following-organizations",
      component: UserFollowsPage,
    },
    {
      path: `/users/:id(${UUID_PARAM})/following`,
      name: "user-following",
      component: UserFollowsPage,
    },
    {
      path: `/users/:id(${UUID_PARAM})/followers`,
      name: "user-followers",
      component: UserFollowsPage,
    },
    {
      path: "/organizations/:org/followers",
      name: "organization-followers",
      component: OrganizationFollowersPage,
    },
    { path: "/:org", name: "organization", component: OrganizationPage },
    {
      path: "/:org/:repo",
      name: "repository",
      component: RepositoryPage,
    },
    {
      path: "/:org/:repo/stargazers",
      name: "repository-stargazers",
      component: RepositoryStargazersPage,
    },
    {
      path: "/:org/:repo/commits/:revision(.+)",
      name: "repository-commits",
      component: RepositoryCommitsPage,
    },
    { path: "/:pathMatch(.*)*", redirect: { name: "home" } },
  ],
  scrollBehavior(to, _from, savedPosition) {
    if (savedPosition) {
      return savedPosition;
    }
    if (to.hash) {
      return { el: to.hash, top: 70 };
    }
    return { top: 0 };
  },
});
