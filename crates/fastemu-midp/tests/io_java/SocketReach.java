import java.io.OutputStream;
import javax.microedition.io.Connector;
import javax.microedition.io.ServerSocketConnection;
import javax.microedition.io.StreamConnection;

/**
 * Network policy Allow. Listens on a port of its own and prints the
 * address and port it reports, then greets the two clients io_socket.rs
 * connects with: "hello" and the client's number.
 */
public class SocketReach {
    public static void main(String[] args) throws Exception {
        ServerSocketConnection server = (ServerSocketConnection) Connector.open("socket://:0");
        System.out.println("listening " + server.getLocalAddress() + " " + server.getLocalPort());
        for (int i = 0; i < 2; i++) {
            StreamConnection peer = server.acceptAndOpen();
            OutputStream out = peer.openOutputStream();
            out.write(("hello " + i + "\n").getBytes());
            out.close();
            peer.close();
        }
        server.close();
        System.out.println("done");
    }
}
