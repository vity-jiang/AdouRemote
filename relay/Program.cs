using System;
using System.IO;
using System.Net;
using System.Security.Cryptography.X509Certificates;
using System.Threading;

namespace DeskLab {
 internal static class HubProgram {
    static int Main(string[] args){
        if(args.Length!=4&&(args.Length!=5||args[4]!="--p2p")){
            Console.Error.WriteLine("DeskHub <bind-ip> <port> <identity.pfx> <members.txt> [--p2p]");return 2;
        }
        try{
            var secret=Environment.GetEnvironmentVariable("DESKLAB_PFX_PASSWORD");
            Environment.SetEnvironmentVariable("DESKLAB_PFX_PASSWORD",null);
            using(var cert=new X509Certificate2(args[2],secret))
            using(var server=new Hub(cert,IPAddress.Parse(args[0]),int.Parse(args[1]),File.ReadLines(args[3])))
            using(var websocket=new WebSocketTunnel(18071,int.Parse(args[1]))){
                if(!cert.HasPrivateKey)throw new InvalidDataException();
                Console.WriteLine("P2P matching ready. Public certificate SHA256 "+KeyMaterial.Hex(cert.RawData));
                if(Console.IsInputRedirected){
                    using(var stop=new ManualResetEvent(false))stop.WaitOne();
                }else{
                    Console.WriteLine("Press Enter to stop.");
                    Console.ReadLine();
                }
            }
            return 0;
        }catch(Exception e){Console.Error.WriteLine("Could not initialize the private relay: "+e.GetType().Name+" "+e.Message);return 1;}
    }
 }
}
