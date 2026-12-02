import { faGlobe, faRoute } from '@fortawesome/free-solid-svg-icons';
import { Extension, ExtensionContext } from 'shared';
import type { IconLike } from '@/elements/data-display/Icon.tsx';
import AdminPage from './AdminPage.tsx';
import ServerHostnames from './ServerHostnames.tsx';

class DevFelix920506GateroutingExtension extends Extension {
  public cardConfigurationPage: React.FC | null = AdminPage;
  public cardComponent: React.FC | null = null;
  public cardIcon: IconLike | null = faRoute;

  public initialize(ctx: ExtensionContext): void {
    ctx.extensionRegistry.enterRoutes((routes) =>
      routes.addServerRoute({
        name: 'Hostnames',
        icon: faGlobe,
        path: '/hostnames',
        element: ServerHostnames,
        permission: 'hostnames.read',
      }),
    );
    ctx.extensionRegistry.permissionIcons.addAdminPermissionIcon('gate-routing', faRoute);
    ctx.extensionRegistry.permissionIcons.addServerPermissionIcon('hostnames', faGlobe);
  }
}

export default new DevFelix920506GateroutingExtension();
